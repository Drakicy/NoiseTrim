use anyhow::{Context, Result};
use sonora::{
    AudioProcessing, Config, StreamConfig,
    config::{AdaptiveDigital, FixedDigital, GainController2},
};

use super::{AutoLevelGain, Frame, HOP, RATE, blend, mean_power};

const MAX_BOOST_DB: f32 = 18.0;
const MAX_GAIN_CHANGE_DB_PER_SECOND: f32 = 18.0;
const MAX_OUTPUT_NOISE_DBFS: f32 = -50.0;
const SPEECH_CREST_DB: f32 = 14.0;
const PEAK_CEILING_DBFS: f32 = -1.0;
const PEAK_CEILING: f32 = 0.891_250_9;
const GAIN_SAMPLE_HOPS: usize = RATE / HOP / 10;
const MIN_GAIN_SAMPLE_POWER: f32 = 1e-5; // −50 dBFS

#[derive(Default)]
pub(super) struct AutoGain {
    active: Option<Agc2>,
    pub(super) learned_gain: Option<AutoLevelGain>,
    gain_sample_hops: usize,
}

impl Clone for AutoGain {
    fn clone(&self) -> Self {
        // Each stream cloned from the pipeline template starts with fresh AGC2 state.
        Self::default()
    }
}

impl AutoGain {
    pub(super) fn apply(
        &mut self,
        input: &Frame,
        enabled: bool,
        target_dbfs: i32,
    ) -> Result<Frame> {
        if !enabled {
            let Some(mut active) = self.active.take() else {
                return Ok(*input);
            };
            let mut wet = active.process(input)?;
            blend(input, &mut wet, &mut 1.0, 0.0);
            return Ok(wet);
        }

        let Some(active) = &mut self.active else {
            let initial_gain_db = saved_boost(self.learned_gain, target_dbfs).unwrap_or(0.0);
            let mut active = Agc2::new(target_dbfs, initial_gain_db);
            let mut wet = active.process(input)?;
            blend(input, &mut wet, &mut 0.0, 1.0);
            self.active = Some(active);
            return Ok(wet);
        };

        if active.target_dbfs == target_dbfs {
            let output = active.process(input)?;
            self.gain_sample_hops = (self.gain_sample_hops + 1) % GAIN_SAMPLE_HOPS;
            if self.gain_sample_hops == 0
                && let Some(boost_db) = measured_boost(input, &output)
            {
                self.learned_gain = Some(AutoLevelGain {
                    target_dbfs,
                    boost_db,
                });
            }
            return Ok(output);
        }

        // Sonora resets AGC2 on a configuration change. Start near the previous gain
        // and crossfade this block so changing the target does not cause a step.
        let previous = active.process(input)?;
        let initial_gain_db = measured_boost(input, &previous)
            .or_else(|| saved_boost(self.learned_gain, active.target_dbfs))
            .unwrap_or(0.0);
        active
            .engine
            .apply_config(agc2_config(target_dbfs, initial_gain_db));
        active.target_dbfs = target_dbfs;
        let mut wet = active.process(input)?;
        blend(&previous, &mut wet, &mut 0.0, 1.0);
        Ok(wet)
    }
}

fn saved_boost(gain: Option<AutoLevelGain>, target_dbfs: i32) -> Option<f32> {
    let gain = gain?;
    (gain.target_dbfs == target_dbfs && (0.0..=MAX_BOOST_DB).contains(&gain.boost_db))
        .then_some(gain.boost_db)
}

fn measured_boost(input: &Frame, output: &Frame) -> Option<f32> {
    let input_power = mean_power(input);
    // Sample an audible block away from the limiter knee, where level ratios reflect the gain.
    if input_power < MIN_GAIN_SAMPLE_POWER || output.iter().any(|sample| sample.abs() >= 0.8) {
        return None;
    }
    let gain_db = 10.0 * (mean_power(output) / input_power).log10() - PEAK_CEILING_DBFS;
    gain_db
        .is_finite()
        .then(|| gain_db.clamp(0.0, MAX_BOOST_DB))
}

struct Agc2 {
    engine: Box<AudioProcessing>,
    target_dbfs: i32,
}

impl Agc2 {
    fn new(target_dbfs: i32, initial_gain_db: f32) -> Self {
        let engine = AudioProcessing::builder()
            .capture_config(StreamConfig::new(RATE as u32, 1))
            .config(agc2_config(target_dbfs, initial_gain_db))
            .build();
        Self {
            engine: Box::new(engine),
            target_dbfs,
        }
    }

    fn process(&mut self, input: &Frame) -> Result<Frame> {
        let mut output = [0.0; HOP];
        self.engine
            .process_capture_f32(&[input], &mut [&mut output])
            .context("Process Auto level with AGC2")?;
        Ok(output.map(|sample| sample * PEAK_CEILING))
    }
}

fn agc2_config(target_dbfs: i32, initial_boost_db: f32) -> Config {
    // Targets above zero adaptive headroom use fixed gain before Sonora's limiter.
    let headroom_db = -target_dbfs as f32 - SPEECH_CREST_DB;
    let fixed_gain_db = (-headroom_db).max(0.0);
    let max_adaptive_gain_db = MAX_BOOST_DB - fixed_gain_db;
    Config {
        gain_controller2: Some(GainController2 {
            adaptive_digital: Some(AdaptiveDigital {
                // AGC2's saturation protector estimates crest factor separately.
                headroom_db: headroom_db.max(0.0),
                max_gain_db: max_adaptive_gain_db,
                initial_gain_db: (initial_boost_db - fixed_gain_db)
                    .clamp(0.0, max_adaptive_gain_db),
                max_gain_change_db_per_second: MAX_GAIN_CHANGE_DB_PER_SECOND,
                max_output_noise_level_dbfs: MAX_OUTPUT_NOISE_DBFS - fixed_gain_db,
            }),
            fixed_digital: FixedDigital {
                gain_db: fixed_gain_db,
            },
            ..GainController2::default()
        }),
        ..Config::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upper_target_adds_gain_within_the_total_boost_cap() {
        let config = agc2_config(-10, 18.0).gain_controller2.unwrap();
        let adaptive = config.adaptive_digital.unwrap();
        assert_eq!(
            adaptive.initial_gain_db + config.fixed_digital.gain_db,
            18.0
        );
        assert_eq!(adaptive.max_gain_db + config.fixed_digital.gain_db, 18.0);
        assert_eq!(
            adaptive.max_output_noise_level_dbfs + config.fixed_digital.gain_db,
            -50.0
        );

        let input = [0.02; HOP];
        let at_minus_14 = Agc2::new(-14, 0.0).process(&input).unwrap();
        let at_minus_10 = Agc2::new(-10, 0.0).process(&input).unwrap();
        let difference = super::super::rms(&at_minus_10) - super::super::rms(&at_minus_14);
        assert!(
            (difference - 4.0).abs() < 0.1,
            "target difference: {difference:.2} dB"
        );
    }

    #[test]
    fn saved_boost_is_used_on_the_next_session() {
        let reader = hound::WavReader::new(std::io::Cursor::new(include_bytes!(
            "../../tests/fixtures/speech.wav"
        )))
        .unwrap();
        let speech: Vec<_> = reader
            .into_samples::<i16>()
            .map(|sample| f32::from(sample.unwrap()) / 32768.0)
            .collect();
        let scale = 10.0_f32.powf((-34.0 - super::super::rms(&speech)) / 20.0);
        let mut original = AutoGain::default();
        for hop in 0..800 {
            let frame = std::array::from_fn(|i| speech[(hop * HOP + i) % speech.len()] * scale);
            original.apply(&frame, true, -20).unwrap();
        }
        let saved = original.learned_gain.unwrap();
        assert!(saved.boost_db > 3.0);

        let probe = [0.02; HOP];
        for target in [-20, -30] {
            let mut reopened = AutoGain {
                learned_gain: Some(saved),
                ..AutoGain::default()
            };
            reopened.apply(&probe, true, target).unwrap();
            let output = reopened.apply(&probe, true, target).unwrap();
            let boost = measured_boost(&probe, &output).unwrap();
            let expected = if target == -20 { saved.boost_db } else { 0.0 };
            assert!(
                (boost - expected).abs() < 0.5,
                "expected {expected}, got {boost}"
            );
        }
    }
}
