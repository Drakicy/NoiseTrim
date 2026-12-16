use super::{Frame, HOP, db_from_power, mean_power};

const MIN_ACTIVE_DBFS: f32 = -65.0;
const MAX_ADJUSTMENT_DB: f32 = 18.0;
const BOOST_PER_HOP_DB: f32 = 0.06;
const CUT_PER_HOP_DB: f32 = 0.6;
const PAUSE_HOPS: u16 = 40;
const PEAK_CEILING: f32 = 0.891_250_9; // −1 dBFS

#[derive(Clone, Default)]
pub(super) struct AutoGain {
    speech_power: f32,
    gain_db: f32,
    quiet_hops: u16,
}

impl AutoGain {
    pub(super) fn apply(&mut self, frame: &mut Frame, enabled: bool, target_dbfs: i32) {
        let previous = self.gain_db;
        if enabled {
            let power = mean_power(frame);
            let active = db_from_power(power) >= MIN_ACTIVE_DBFS;
            if active {
                self.quiet_hops = 0;
                if self.speech_power == 0.0 {
                    self.speech_power = power;
                } else {
                    // Follow louder speech quickly. Let syllable gaps decay more slowly.
                    let weight = if power > self.speech_power {
                        0.25
                    } else {
                        0.035
                    };
                    self.speech_power += weight * (power - self.speech_power);
                }
                let requested = (target_dbfs as f32 - db_from_power(self.speech_power))
                    .clamp(-MAX_ADJUSTMENT_DB, MAX_ADJUSTMENT_DB);
                self.gain_db += (requested - self.gain_db).clamp(-CUT_PER_HOP_DB, BOOST_PER_HOP_DB);
            } else {
                self.quiet_hops = self.quiet_hops.saturating_add(1);
                if self.quiet_hops >= PAUSE_HOPS {
                    self.speech_power = 0.0;
                    self.gain_db += (-self.gain_db).clamp(-0.2, 0.2);
                }
            }
        } else {
            *self = Self::default();
            if previous == 0.0 {
                return;
            }
        }

        let mut start = 10.0_f32.powf(previous / 20.0);
        let mut end = 10.0_f32.powf(self.gain_db / 20.0);
        if enabled {
            let peak = frame
                .iter()
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            let safe = PEAK_CEILING / peak.max(f32::MIN_POSITIVE);
            start = start.min(safe);
            end = end.min(safe);
            self.gain_db = 20.0 * end.log10();
        }
        let step = (end - start) / HOP as f32;
        for (index, sample) in frame.iter_mut().enumerate() {
            *sample *= start + (index + 1) as f32 * step;
        }
    }
}
