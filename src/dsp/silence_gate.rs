use super::{DEFAULT_GATE_THRESHOLD_DBFS, Frame, HOP, RATE, mean_power};

const HYSTERESIS_DB: i32 = 6;
const HOLD_HOPS: usize = RATE * 200 / (1_000 * HOP);
const ATTACK_SAMPLES: usize = RATE * 8 / 1_000;
const RELEASE_SAMPLES: usize = RATE * 16 / 1_000;
const UNITY: usize = ATTACK_SAMPLES * RELEASE_SAMPLES;

#[derive(Clone)]
pub(super) struct SilenceGate {
    threshold_dbfs: i32,
    open_power: f32,
    close_power: f32,
    open: bool,
    quiet_hops: usize,
    gain: usize,
}

impl SilenceGate {
    pub(super) fn new(enabled: bool) -> Self {
        let threshold_dbfs = DEFAULT_GATE_THRESHOLD_DBFS;
        Self {
            threshold_dbfs,
            open_power: db_to_power(threshold_dbfs),
            close_power: db_to_power(threshold_dbfs - HYSTERESIS_DB),
            open: false,
            quiet_hops: 0,
            gain: if enabled { 0 } else { UNITY },
        }
    }

    pub(super) fn apply(&mut self, frame: &mut Frame, enabled: bool, threshold_dbfs: i32) {
        if enabled {
            if self.threshold_dbfs != threshold_dbfs {
                self.threshold_dbfs = threshold_dbfs;
                self.open_power = db_to_power(threshold_dbfs);
                self.close_power = db_to_power(threshold_dbfs - HYSTERESIS_DB);
            }
            let threshold = if self.open {
                self.close_power
            } else {
                self.open_power
            };
            if mean_power(frame) >= threshold {
                self.open = true;
                self.quiet_hops = 0;
            } else if self.open {
                self.quiet_hops += 1;
                self.open = self.quiet_hops < HOLD_HOPS;
            }
        } else {
            self.open = false;
            self.quiet_hops = 0;
        }

        let passing = self.open || !enabled;
        if passing && self.gain == UNITY {
            return;
        }
        if !passing && self.gain == 0 {
            frame.fill(0.0);
            return;
        }
        // Integer steps reach unity and silence exactly, including after a reversal.
        for sample in frame {
            self.gain = if passing {
                (self.gain + RELEASE_SAMPLES).min(UNITY)
            } else {
                self.gain.saturating_sub(ATTACK_SAMPLES)
            };
            *sample *= self.gain as f32 / UNITY as f32;
        }
    }
}

fn db_to_power(db: i32) -> f32 {
    10.0_f32.powf(db as f32 / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_in_the_current_block_and_closes_after_the_hold() {
        let db = DEFAULT_GATE_THRESHOLD_DBFS;
        let loud = [1e-3; HOP];
        let between_thresholds = [4e-5; HOP];
        let quiet = [1e-6; HOP];
        let mut gate = SilenceGate::new(true);
        let mut frame = between_thresholds;
        gate.apply(&mut frame, true, db);
        assert_eq!(frame, [0.0; HOP]);
        let mut frame = loud;
        gate.apply(&mut frame, true, db);
        assert!(frame[0] > 0.0 && frame[0] < loud[0]);
        assert_eq!(&frame[ATTACK_SAMPLES - 1..], &loud[ATTACK_SAMPLES - 1..]);

        for _ in 1..HOLD_HOPS {
            let mut frame = quiet;
            gate.apply(&mut frame, true, db);
            assert_eq!(frame, quiet);
        }
        let mut frame = between_thresholds;
        gate.apply(&mut frame, true, db);
        assert_eq!(frame, between_thresholds);
        for _ in 1..HOLD_HOPS {
            let mut frame = quiet;
            gate.apply(&mut frame, true, db);
            assert_eq!(frame, quiet);
        }
        let mut fade = quiet;
        gate.apply(&mut fade, true, db);
        assert!(fade[0] < quiet[0] && fade[HOP - 1] > 0.0);
        let mut fade = quiet;
        gate.apply(&mut fade, true, db);
        assert!(fade[RELEASE_SAMPLES - HOP - 2] > 0.0);
        assert_eq!(fade[RELEASE_SAMPLES - HOP - 1], 0.0);
    }
}
