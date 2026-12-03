use std::time::{Duration, Instant};

const PEAK_WINDOW: Duration = Duration::from_secs(2);
const REDUCTION_INTERVAL: Duration = Duration::from_secs(4);
const UNDERRUN_HOLD: Duration = Duration::from_secs(10);
const REPEATED_UNDERRUN_WINDOW: Duration = Duration::from_secs(30);

/// Track recent device requests and keep enough queued audio to absorb scheduling jitter.
pub(super) struct PlaybackQueue {
    rate: usize,
    minimum: usize,
    target: usize,
    peak: usize,
    peak_until: Instant,
    reduce_at: Instant,
    last_underrun: Option<Instant>,
}

impl PlaybackQueue {
    pub(super) fn initial_target(rate: usize) -> usize {
        rate / 40
    }

    pub(super) fn new(rate: usize, now: Instant) -> Self {
        Self {
            rate,
            minimum: rate / 50,
            target: Self::initial_target(rate),
            peak: 0,
            peak_until: now,
            reduce_at: now + REDUCTION_INTERVAL,
            last_underrun: None,
        }
    }

    pub(super) fn observe(&mut self, frames: usize, now: Instant) -> usize {
        if frames >= self.peak || now >= self.peak_until {
            self.peak = frames;
            self.peak_until = now + PEAK_WINDOW;
        }
        let desired = self
            .minimum
            .max(self.peak.saturating_add(self.rate / 100))
            .min(self.rate / 5);
        if desired > self.target {
            self.target = desired;
            self.reduce_at = now + REDUCTION_INTERVAL;
        } else if desired < self.target && now >= self.reduce_at {
            // Let the drift correction drain the old buffer gradually.
            self.target = self.target.saturating_sub(self.rate / 200).max(desired);
            self.reduce_at = now + REDUCTION_INTERVAL;
        }
        self.target
    }

    pub(super) fn underrun(&mut self, now: Instant) -> usize {
        let step = self.rate / 200;
        if self.target <= self.minimum + step
            && self
                .last_underrun
                .is_some_and(|last| now.saturating_duration_since(last) < REPEATED_UNDERRUN_WINDOW)
        {
            // Avoid repeatedly returning to a target that starves this device.
            self.minimum = (self.target + step).min(self.rate / 20).max(self.minimum);
        }
        self.last_underrun = Some(now);
        self.target = (self.target + self.rate / 100).min(self.rate / 5);
        self.reduce_at = now + UNDERRUN_HOLD;
        self.target
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resample::Drift;

    #[test]
    fn normal_callbacks_settle_to_twenty_ms_and_a_large_callback_expires() {
        let start = Instant::now();
        let mut queue = PlaybackQueue::new(48_000, start);
        assert_eq!(queue.observe(480, start), 1_200);
        assert_eq!(queue.observe(480, start + Duration::from_secs(4)), 960);
        assert_eq!(queue.observe(1_440, start + Duration::from_secs(6)), 1_920);
        for seconds in 7..22 {
            queue.observe(480, start + Duration::from_secs(seconds));
        }
        assert_eq!(queue.observe(480, start + Duration::from_secs(22)), 960);
    }

    #[test]
    fn underruns_raise_the_target_until_playback_stabilizes() {
        let start = Instant::now();
        let mut queue = PlaybackQueue::new(48_000, start);
        assert_eq!(queue.underrun(start), 1_680);
        assert_eq!(queue.observe(480, start + Duration::from_secs(9)), 1_680);
        assert_eq!(queue.observe(480, start + Duration::from_secs(10)), 1_440);
        assert_eq!(queue.observe(480, start + Duration::from_secs(14)), 1_200);
        assert_eq!(queue.observe(480, start + Duration::from_secs(18)), 960);
    }

    #[test]
    fn repeated_underruns_raise_the_minimum_for_the_stream() {
        let start = Instant::now();
        let mut queue = PlaybackQueue::new(48_000, start);
        for seconds in 0..45 {
            let now = start + Duration::from_secs(seconds);
            queue.observe(480, now);
            if matches!(seconds, 5 | 21) {
                queue.underrun(now);
            }
        }
        assert_eq!(queue.observe(480, start + Duration::from_secs(45)), 1_200);
    }

    #[test]
    fn queue_recovers_from_a_stall_with_jitter_and_independent_clocks() {
        let rate = 48_000;
        let start = Instant::now();
        for ppm in [-350.0, 350.0] {
            let mut buffer = PlaybackQueue::new(rate, start);
            let mut drift = Drift::new();
            let mut available = 0.0;
            let mut target = PlaybackQueue::initial_target(rate);
            let mut primed = false;
            let mut underruns = 0;
            for hop in 0..7_000 {
                let now = start + Duration::from_millis(hop * 10);
                // Vary which callback arrives first. One short capture stall is
                // long enough to exhaust the queue and exercise re-priming.
                let capture_late = hop % 71 == 3;
                let samples = if (4_000..4_004).contains(&hop) {
                    0.0
                } else {
                    480.0 * drift.trim(available as usize, target, rate)
                };
                if !capture_late {
                    available += samples;
                }
                // One playback callback arrives a block late and requests two hops.
                if hop != 2_500 {
                    let frames = if hop == 2_501 { 960 } else { 480 };
                    target = buffer.observe(frames, now);
                    primed |= available >= target as f64;
                    if primed {
                        let requested = frames as f64 * (1.0 + ppm / 1e6);
                        if available < requested {
                            underruns += 1;
                            assert_eq!(hop / 10, 400, "Unexpected underrun at hop {hop}");
                            primed = false;
                            target = buffer.underrun(now);
                        }
                        available = (available - requested).max(0.0);
                    }
                }
                if capture_late {
                    available += samples;
                }
                assert!(available < (rate / 4) as f64);
            }
            assert_eq!(underruns, 1);
            assert_eq!(target, rate / 50);
            assert!(primed);
        }
    }
}
