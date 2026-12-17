use super::{Frame, HOP, RATE, db_from_power, mean_power};

const WINDOW_HOPS: usize = RATE * 400 / 1_000 / HOP;

/// RMS over the most recent 400 ms of output, including pauses.
pub(crate) struct OutputAverage {
    powers: [f64; WINDOW_HOPS],
    sum: f64,
    next: usize,
}

impl OutputAverage {
    pub(crate) fn new() -> Self {
        Self {
            powers: [0.0; WINDOW_HOPS],
            sum: 0.0,
            next: 0,
        }
    }

    pub(crate) fn push(&mut self, frame: &Frame) -> f32 {
        let power = mean_power(frame);
        let power = if power.is_finite() {
            f64::from(power)
        } else {
            0.0
        };
        self.sum += power - self.powers[self.next];
        self.powers[self.next] = power;
        self.next = (self.next + 1) % WINDOW_HOPS;
        db_from_power((self.sum / WINDOW_HOPS as f64) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::FLOOR_DB;

    #[test]
    fn average_follows_gain_and_clears_after_400_ms_of_silence() {
        let mut meter = OutputAverage::new();
        let quiet = [0.1; HOP];
        let louder = [0.2; HOP];
        let silence = [0.0; HOP];
        let mut push = |frame, hops| (0..hops).map(|_| meter.push(frame)).last().unwrap();

        assert_eq!(push(&silence, 1), FLOOR_DB);
        assert!((push(&quiet, 10) + 26.02).abs() < 0.01);
        assert!((push(&quiet, 30) + 20.0).abs() < 0.01);
        assert!((push(&louder, 20) + 16.02).abs() < 0.01);
        assert!((push(&louder, 20) + 13.98).abs() < 0.01);
        assert!((push(&silence, 20) + 16.99).abs() < 0.01);
        assert!(push(&silence, 19) > FLOOR_DB);
        assert_eq!(push(&silence, 1), FLOOR_DB);
    }
}
