use super::{FLOOR_DB, Frame, HOP, RATE, db_from_power, mean_power};

const WINDOW_HOPS: usize = 3 * RATE / HOP;
const UPDATE_HOPS: usize = RATE / HOP / 10;
const MIN_ACTIVE_HOPS: usize = 4 * UPDATE_HOPS;

/// Estimates active speech level without adjusting the audio.
pub(crate) struct SpeechLevel {
    powers: [f32; WINDOW_HOPS],
    next: usize,
    filled: usize,
    level_db: f32,
}

impl SpeechLevel {
    pub(crate) fn new() -> Self {
        Self {
            powers: [0.0; WINDOW_HOPS],
            next: 0,
            filled: 0,
            level_db: FLOOR_DB,
        }
    }

    pub(crate) fn push(&mut self, frame: &Frame) -> Option<f32> {
        let power = mean_power(frame);
        self.powers[self.next] = if power.is_finite() { power } else { 0.0 };
        self.next = (self.next + 1) % WINDOW_HOPS;
        self.filled = (self.filled + 1).min(WINDOW_HOPS);
        if !self.next.is_multiple_of(UPDATE_HOPS) || self.filled < MIN_ACTIVE_HOPS {
            return None;
        }

        let mut powers = self.powers;
        let window = &mut powers[..self.filled];
        window.sort_unstable_by(f32::total_cmp);
        let quiet = window[window.len() / 5];
        let loud = window[window.len() * 9 / 10];
        // Exclude the room tone (+6 dB above the quiet reference), weak tails
        // (−12 dB below the loud reference), and levels below −65 dBFS.
        let threshold = (quiet * 4.0).max(loud * 0.063_096).max(3.162_277_7e-7);
        let active = &window[window.partition_point(|&power| power < threshold)..];
        let target_db = if active.len() >= MIN_ACTIVE_HOPS {
            db_from_power(active.iter().sum::<f32>() / active.len() as f32)
        } else {
            FLOOR_DB
        };
        self.level_db += (target_db - self.level_db) * 0.25;
        Some(self.level_db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_level_ignores_steady_background() {
        let mut meter = SpeechLevel::new();
        let noise = [0.002; HOP];
        for db in (0..WINDOW_HOPS).filter_map(|_| meter.push(&noise)) {
            assert_eq!(db, FLOOR_DB);
        }
    }

    #[test]
    fn speech_level_tracks_gain_slowly_and_forgets_old_speech() {
        let mut meter = SpeechLevel::new();
        let mut run = |amplitude: f32, hops| {
            (0..hops)
                .filter_map(|hop| {
                    let sample = if hop % 10 < 6 { amplitude } else { 0.0 };
                    meter.push(&[sample; HOP])
                })
                .last()
                .unwrap()
        };
        assert!((run(0.1, WINDOW_HOPS) + 20.0).abs() < 0.1);
        let next = run(0.2, UPDATE_HOPS);
        assert!(next > -20.0 && next < -19.0);
        assert!((run(0.2, WINDOW_HOPS * 2) + 13.98).abs() < 0.1);
        assert!(run(0.0, WINDOW_HOPS * 2) < -90.0);
    }
}
