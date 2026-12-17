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
    pub(super) fn new(rate: usize, period: Option<usize>, now: Instant) -> Self {
        // A negotiated period only needs one processing hop of headroom.
        let minimum = period.map_or(rate / 50, |period| (period + rate / 100).min(rate / 5));
        Self {
            rate,
            minimum,
            target: period.map_or(rate / 40, |_| minimum),
            peak: 0,
            peak_until: now,
            reduce_at: now + REDUCTION_INTERVAL,
            last_underrun: None,
        }
    }

    pub(super) fn target(&self) -> usize {
        self.target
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

/// Track PipeWire's recent quantum so a temporary increase can drain again.
#[cfg(native_pipewire)]
pub(super) struct GraphLead {
    target: usize,
    smaller_peak: usize,
    reduce_at: Instant,
}

#[cfg(native_pipewire)]
impl GraphLead {
    pub(super) fn new(target: usize, now: Instant) -> Self {
        Self {
            target,
            smaller_peak: 0,
            reduce_at: now + PEAK_WINDOW,
        }
    }

    pub(super) fn observe(&mut self, needed: usize, now: Instant) -> usize {
        if needed >= self.target {
            *self = Self::new(needed, now);
        } else {
            self.smaller_peak = self.smaller_peak.max(needed);
            if now >= self.reduce_at {
                *self = Self::new(self.smaller_peak, now);
            }
        }
        self.target
    }
}

/// Tracks audio whose playback slot has already been filled with silence.
#[derive(Default)]
pub(super) struct LateAudio {
    pending: usize,
    missed_periods: u8,
}

impl LateAudio {
    pub(super) fn discard(&mut self, input: &mut rtrb::Consumer<f32>) {
        let discard = self.pending.min(input.slots());
        if discard != 0
            && let Ok(chunk) = input.read_chunk(discard)
        {
            chunk.commit_all();
            self.pending -= discard;
        }
    }

    /// Consecutive misses can mean capture lost a whole period. In that case
    /// start a new timeline once the queue has enough audio to resume.
    pub(super) fn complete_period(&mut self, missing: usize) -> bool {
        if missing == 0 {
            self.missed_periods = 0;
            return false;
        }
        self.pending += missing;
        self.missed_periods += 1;
        if self.missed_periods == 2 {
            *self = Self::default();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resample::Drift;

    #[cfg(native_pipewire)]
    #[test]
    fn graph_lead_recovers_after_a_larger_quantum_without_ignoring_recent_peaks() {
        let start = Instant::now();
        let mut lead = GraphLead::new(960, start);
        assert_eq!(lead.observe(2_400, start), 2_400);
        assert_eq!(lead.observe(960, start + Duration::from_secs(1)), 2_400);
        assert_eq!(
            lead.observe(1_440, start + Duration::from_millis(1_500)),
            2_400
        );
        assert_eq!(lead.observe(960, start + Duration::from_secs(2)), 1_440);
        assert_eq!(lead.observe(960, start + Duration::from_secs(4)), 960);
    }

    #[test]
    fn a_short_shared_period_starts_with_one_hop_of_headroom() {
        let start = Instant::now();
        let mut queue = PlaybackQueue::new(48_000, Some(128), start);
        assert_eq!(queue.target(), 608);
        assert_eq!(queue.observe(128, start), 608);
        assert_eq!(queue.observe(480, start), 960);
        assert_eq!(queue.observe(128, start + Duration::from_secs(8)), 720);
        assert_eq!(queue.observe(128, start + Duration::from_secs(12)), 608);
    }

    #[test]
    fn normal_callbacks_settle_to_twenty_ms_and_a_large_callback_expires() {
        let start = Instant::now();
        let mut queue = PlaybackQueue::new(48_000, None, start);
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
        let mut queue = PlaybackQueue::new(48_000, None, start);
        assert_eq!(queue.underrun(start), 1_680);
        assert_eq!(queue.observe(480, start + Duration::from_secs(9)), 1_680);
        assert_eq!(queue.observe(480, start + Duration::from_secs(10)), 1_440);
        assert_eq!(queue.observe(480, start + Duration::from_secs(14)), 1_200);
        assert_eq!(queue.observe(480, start + Duration::from_secs(18)), 960);
    }

    #[test]
    fn repeated_underruns_raise_the_minimum_for_the_stream() {
        let start = Instant::now();
        let mut queue = PlaybackQueue::new(48_000, None, start);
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
            let mut buffer = PlaybackQueue::new(rate, None, start);
            let mut drift = Drift::new();
            let mut available = 0.0;
            let mut target = buffer.target();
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
