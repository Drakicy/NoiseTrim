use super::{
    Frame, HOP, MAX_GAIN_TARGET_DBFS, MAX_OUTPUT_GAIN_DB, MIN_GAIN_TARGET_DBFS, MIN_OUTPUT_GAIN_DB,
    RATE,
};

const PEAK_CEILING_DBFS: f32 = -1.0;
const PEAK_CEILING: f32 = 0.891_250_9;
const FIT_HOPS: usize = 3 * RATE / HOP;
const MIN_ACTIVE_HOPS: usize = (RATE / HOP) * 4 / 10;

#[derive(Clone)]
pub(super) struct OutputGain {
    db: i32,
    gain: f32,
    peak_gain: f32,
}

impl OutputGain {
    pub(super) fn new(db: i32) -> Self {
        Self {
            db,
            gain: gain_factor(db),
            peak_gain: 1.0,
        }
    }

    pub(super) fn apply(&mut self, mut frame: Frame, db: i32) -> Frame {
        if self.db != db {
            let next_gain = gain_factor(db);
            ramp(&mut frame, self.gain, next_gain);
            self.db = db;
            self.gain = next_gain;
        } else if db != 0 {
            for sample in &mut frame {
                *sample *= self.gain;
            }
        }

        let peak = frame.iter().map(|sample| sample.abs()).fold(0.0, f32::max);
        let limit = (PEAK_CEILING / peak).min(1.0);
        // Use the peak in this block for immediate protection, then release over later blocks.
        let start = self.peak_gain.min(limit);
        let end = (start + (1.0 - start) * 0.1).min(limit);
        if start < 1.0 {
            ramp(&mut frame, start, end);
        }
        self.peak_gain = end;
        frame
    }
}

fn gain_factor(db: i32) -> f32 {
    10.0_f32.powf(db as f32 / 20.0)
}

fn ramp(frame: &mut Frame, start: f32, end: f32) {
    let step = (end - start) / HOP as f32;
    for (index, sample) in frame.iter_mut().enumerate() {
        *sample *= start + step * (index + 1) as f32;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GainFitResult {
    Fitted { gain_db: i32, limited: bool },
    TooQuiet,
}

/// A one-time measurement of the denoised signal before output gain.
pub struct GainFit {
    target_dbfs: i32,
    powers: [f32; FIT_HOPS],
    filled: usize,
    peak: f32,
}

impl GainFit {
    pub fn new(target_dbfs: i32) -> Self {
        Self {
            target_dbfs: target_dbfs.clamp(MIN_GAIN_TARGET_DBFS, MAX_GAIN_TARGET_DBFS),
            powers: [0.0; FIT_HOPS],
            filled: 0,
            peak: 0.0,
        }
    }

    pub fn push(&mut self, frame: &Frame) -> Option<GainFitResult> {
        let power = self.powers.get_mut(self.filled)?;
        let mut energy = 0.0;
        for sample in frame.iter().copied().filter(|sample| sample.is_finite()) {
            energy += sample * sample;
            self.peak = self.peak.max(sample.abs());
        }
        *power = energy / HOP as f32;
        self.filled += 1;
        (self.filled == FIT_HOPS).then(|| self.finish())
    }

    fn finish(&mut self) -> GainFitResult {
        self.powers.sort_unstable_by(f32::total_cmp);
        let quiet = self.powers[FIT_HOPS / 5];
        let loud = self.powers[FIT_HOPS * 9 / 10];
        // Exclude the estimated room tone (+6 dB above the quiet reference),
        // weak tails (−12 dB below the loud reference), and levels below −65 dBFS.
        let threshold = (quiet * 4.0).max(loud * 0.063_096).max(3.162_277_7e-7);
        let active = &self.powers[self.powers.partition_point(|&power| power < threshold)..];
        if active.len() < MIN_ACTIVE_HOPS {
            return GainFitResult::TooQuiet;
        }

        let speech_dbfs = 10.0 * (active.iter().sum::<f32>() / active.len() as f32).log10();
        let desired = (self.target_dbfs as f32 - speech_dbfs).round() as i32;
        let peak_limit = (PEAK_CEILING_DBFS - 20.0 * self.peak.log10()).floor() as i32;
        let gain_db = desired
            .min(peak_limit)
            .clamp(MIN_OUTPUT_GAIN_DB, MAX_OUTPUT_GAIN_DB);
        GainFitResult::Fitted {
            gain_db,
            limited: gain_db != desired,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_ignores_a_steady_background() {
        let mut fit = GainFit::new(-20);
        let steady_noise = [0.002; HOP];
        let result = (0..FIT_HOPS).find_map(|_| fit.push(&steady_noise));
        assert_eq!(result, Some(GainFitResult::TooQuiet));
    }

    #[test]
    fn fit_reserves_headroom_for_the_loudest_peak() {
        let mut fit = GainFit::new(-10);
        let result = (0..FIT_HOPS).find_map(|hop| {
            let mut frame = if hop < 100 { [0.0; HOP] } else { [0.025; HOP] };
            if hop == 150 {
                frame[0] = 0.8;
            }
            fit.push(&frame)
        });
        assert_eq!(
            result,
            Some(GainFitResult::Fitted {
                gain_db: 0,
                limited: true
            })
        );
    }
}
