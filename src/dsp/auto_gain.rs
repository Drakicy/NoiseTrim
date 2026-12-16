use anyhow::{Context, Result};
use sonora::{
    AudioProcessing, Config, StreamConfig,
    config::{AdaptiveDigital, GainController2},
};

use super::{Frame, HOP, RATE, blend, rms};

const MAX_BOOST_DB: f32 = 18.0;
const SPEECH_CREST_DB: f32 = 14.0;
const PEAK_CEILING_DBFS: f32 = -1.0;
const PEAK_CEILING: f32 = 0.891_250_9;

#[derive(Default)]
pub(super) struct AutoGain {
    active: Option<Agc2>,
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
            let mut active = Agc2::new(target_dbfs);
            let mut wet = active.process(input)?;
            blend(input, &mut wet, &mut 0.0, 1.0);
            self.active = Some(active);
            return Ok(wet);
        };

        if active.target_dbfs == target_dbfs {
            return active.process(input);
        }

        // Sonora resets AGC2 on a configuration change. Start near the previous gain
        // and crossfade this block so changing the target does not cause a step.
        let previous = active.process(input)?;
        let initial_gain_db =
            (rms(&previous) - rms(input) - PEAK_CEILING_DBFS).clamp(0.0, MAX_BOOST_DB);
        active
            .engine
            .apply_config(agc2_config(target_dbfs, initial_gain_db));
        active.target_dbfs = target_dbfs;
        let mut wet = active.process(input)?;
        blend(&previous, &mut wet, &mut 0.0, 1.0);
        Ok(wet)
    }
}

struct Agc2 {
    engine: Box<AudioProcessing>,
    target_dbfs: i32,
}

impl Agc2 {
    fn new(target_dbfs: i32) -> Self {
        let engine = AudioProcessing::builder()
            .capture_config(StreamConfig::new(RATE as u32, 1))
            .config(agc2_config(target_dbfs, 0.0))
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

fn agc2_config(target_dbfs: i32, initial_gain_db: f32) -> Config {
    Config {
        gain_controller2: Some(GainController2 {
            adaptive_digital: Some(AdaptiveDigital {
                // AGC2's saturation protector estimates crest factor separately.
                headroom_db: (-target_dbfs as f32 - SPEECH_CREST_DB).max(0.0),
                max_gain_db: MAX_BOOST_DB,
                initial_gain_db,
                ..AdaptiveDigital::default()
            }),
            ..GainController2::default()
        }),
        ..Config::default()
    }
}
