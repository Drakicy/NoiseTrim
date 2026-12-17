use super::{Frame, HOP};

const PEAK_CEILING: f32 = 0.891_250_9; // −1 dBFS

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
