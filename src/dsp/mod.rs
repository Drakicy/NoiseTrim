pub mod butterworth;
mod dpdfnet;
mod silence_gate;

use anyhow::Result;
use serde::{Deserialize, Deserializer, Serialize};

use self::{butterworth::HighPass, silence_gate::SilenceGate};

pub const RATE: usize = 48_000;
pub const HOP: usize = 480;
pub const DELAY_SAMPLES: usize = dpdfnet::DELAY_HOPS * HOP;
pub const FLOOR_DB: f32 = -100.0;
pub const FULL_ATTENUATION_DB: i32 = 100;
pub const MIN_GAIN_DB: i32 = -24;
pub const MAX_GAIN_DB: i32 = 24;
pub const DEFAULT_GATE_THRESHOLD_DBFS: i32 = -85;
pub const MIN_GATE_THRESHOLD_DBFS: i32 = -100;
pub const MAX_GATE_THRESHOLD_DBFS: i32 = -30;
const DENOISER_RESTART_HOPS: usize = 12;
pub type Frame = [f32; HOP];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    pub input_gain_db: i32,
    pub high_pass: bool,
    pub cutoff: f32,
    pub denoise: bool,
    #[serde(deserialize_with = "deserialize_decibels::<_, FULL_ATTENUATION_DB>")]
    pub attenuation: i32,
    pub gate: bool,
    pub gate_threshold_dbfs: i32,
    #[serde(deserialize_with = "deserialize_decibels::<_, 0>")]
    pub output_gain_db: i32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            input_gain_db: 0,
            high_pass: true,
            cutoff: 80.0,
            denoise: true,
            attenuation: FULL_ATTENUATION_DB,
            gate: false,
            gate_threshold_dbfs: DEFAULT_GATE_THRESHOLD_DBFS,
            output_gain_db: 0,
        }
    }
}

impl Params {
    pub fn sanitized(mut self) -> Self {
        let defaults = Self::default();
        self.input_gain_db = self.input_gain_db.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
        self.cutoff = finite_or(self.cutoff, defaults.cutoff).clamp(40.0, 200.0);
        self.attenuation = self.attenuation.clamp(0, FULL_ATTENUATION_DB);
        self.gate_threshold_dbfs = self
            .gate_threshold_dbfs
            .clamp(MIN_GATE_THRESHOLD_DBFS, MAX_GATE_THRESHOLD_DBFS);
        self.output_gain_db = self.output_gain_db.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
        self
    }
}

fn deserialize_decibels<'de, D: Deserializer<'de>, const DEFAULT: i32>(
    deserializer: D,
) -> Result<i32, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum SavedDecibels {
        Integer(i32),
        Legacy(f64),
    }

    Ok(match SavedDecibels::deserialize(deserializer)? {
        SavedDecibels::Integer(db) => db,
        SavedDecibels::Legacy(db) if db.is_finite() => db.round() as i32,
        SavedDecibels::Legacy(_) => DEFAULT,
    })
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

#[derive(Clone, Copy)]
pub struct Levels {
    /// Input/output RMS for each stage, in dBFS.
    pub stages: [[f32; 2]; 3],
}

impl Default for Levels {
    fn default() -> Self {
        Self {
            stages: [[FLOOR_DB; 2]; 3],
        }
    }
}

pub fn rms(samples: &[f32]) -> f32 {
    db_from_power(mean_power(samples))
}

fn mean_power(samples: &[f32]) -> f32 {
    samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32
}

pub fn db_from_power(power: f32) -> f32 {
    (10.0 * power.max(f32::MIN_POSITIVE).log10()).clamp(FLOOR_DB, 0.0)
}

#[derive(Clone)]
struct Delay {
    samples: Vec<f32>,
    next: usize,
}

impl Delay {
    fn new(samples: usize) -> Self {
        assert!(samples >= HOP);
        Self {
            samples: vec![0.0; samples],
            next: 0,
        }
    }

    fn push(&mut self, mut input: Frame) -> Frame {
        let first = HOP.min(self.samples.len() - self.next);
        let (head, tail) = input.split_at_mut(first);
        head.swap_with_slice(&mut self.samples[self.next..self.next + first]);
        tail.swap_with_slice(&mut self.samples[..tail.len()]);
        self.next = (self.next + HOP) % self.samples.len();
        input
    }
}

#[derive(Clone)]
struct Gain {
    db: i32,
    linear: f32,
}

impl Gain {
    fn new(db: i32) -> Self {
        Self {
            db,
            linear: db_to_gain(db),
        }
    }

    fn apply(&mut self, frame: &mut Frame, db: i32) {
        if self.db != db {
            // Ramp gain changes over one 10 ms block.
            let target = db_to_gain(db);
            let start = f64::from(self.linear);
            let end = f64::from(target);
            for (index, sample) in frame.iter_mut().enumerate() {
                let progress = (index + 1) as f64 / HOP as f64;
                let gain = (start * (1.0 - progress) + end * progress) as f32;
                *sample = (*sample * gain).clamp(-1.0, 1.0);
            }
            self.linear = target;
            self.db = db;
        } else if self.linear != 1.0 {
            for sample in frame {
                *sample = (*sample * self.linear).clamp(-1.0, 1.0);
            }
        }
    }
}

#[derive(Clone)]
pub struct Pipeline {
    input_gain: Gain,
    high_pass: HighPass,
    high_pass_mix: f32,
    dry_delay: Delay,
    denoiser: Box<dpdfnet::Denoiser>,
    denoiser_mix: f32,
    denoiser_warmup: usize,
    gate: SilenceGate,
    output_gain: Gain,
}

impl Pipeline {
    /// Build on the worker that will run inference.
    pub fn new(params: Params) -> Result<Self> {
        let params = params.sanitized();
        Ok(Self {
            input_gain: Gain::new(params.input_gain_db),
            high_pass: HighPass::new(params.cutoff),
            high_pass_mix: f32::from(params.high_pass),
            dry_delay: Delay::new(DELAY_SAMPLES),
            denoiser: Box::new(dpdfnet::Denoiser::new()?),
            denoiser_mix: 0.0,
            denoiser_warmup: dpdfnet::DELAY_HOPS,
            gate: SilenceGate::new(params.gate),
            output_gain: Gain::new(params.output_gain_db),
        })
    }

    pub(crate) fn for_capture(&self, gate_enabled: bool) -> Self {
        let mut pipeline = self.clone();
        pipeline.gate = SilenceGate::new(gate_enabled);
        pipeline
    }

    pub fn delay_samples(&self) -> usize {
        DELAY_SAMPLES
    }

    pub fn process(&mut self, raw: &Frame, params: Params) -> Result<(Frame, Levels)> {
        self.process_frame(raw, params, true)
    }

    pub(crate) fn process_frame(
        &mut self,
        raw: &Frame,
        params: Params,
        measure: bool,
    ) -> Result<(Frame, Levels)> {
        let params = params.sanitized();
        let mut input = *raw;
        self.input_gain.apply(&mut input, params.input_gain_db);
        let mut filtered = input;
        self.high_pass.set_cutoff(params.cutoff);
        self.high_pass.process(&mut filtered);
        blend(
            &input,
            &mut filtered,
            &mut self.high_pass_mix,
            f32::from(params.high_pass),
        );

        let dry = self.dry_delay.push(filtered);
        let mut denoised = dry;
        let denoise = params.denoise && params.attenuation > 0;
        if denoise || self.denoiser_mix > 0.0 {
            if self.denoiser_warmup == DENOISER_RESTART_HOPS {
                self.denoiser.reset();
            }
            self.denoiser.process(&filtered, &mut denoised)?;
            let target = if !denoise || self.denoiser_warmup != 0 {
                0.0
            } else if params.attenuation == FULL_ATTENUATION_DB {
                1.0
            } else {
                1.0 - 10.0_f32.powf(-(params.attenuation as f32) / 20.0)
            };
            blend(&dry, &mut denoised, &mut self.denoiser_mix, target);
            self.denoiser_warmup = self.denoiser_warmup.saturating_sub(1);
        } else {
            self.denoiser_warmup = DENOISER_RESTART_HOPS;
        }

        let mut output = denoised;
        self.gate
            .apply(&mut output, params.gate, params.gate_threshold_dbfs);
        output = output.map(|sample| sample.clamp(-1.0, 1.0));

        let levels = if measure {
            Levels {
                stages: [
                    [rms(&input), rms(&filtered)],
                    [rms(&dry), rms(&denoised)],
                    [rms(&denoised), rms(&output)],
                ],
            }
        } else {
            Levels::default()
        };
        self.output_gain.apply(&mut output, params.output_gain_db);
        Ok((output, levels))
    }
}

fn db_to_gain(db: i32) -> f32 {
    // Keep the multiplier finite even at gain values that clip every nonzero sample.
    10.0_f32.powf(db as f32 / 20.0).min(f32::MAX)
}

fn tracked_input_gain(samples: &[f32], power: &mut f32, target_rms: f32, decay: f32) -> f32 {
    const MAX_GAIN: f32 = 31.622_776; // +30 dB

    let (energy, peak) = samples
        .iter()
        .fold((0.0_f32, 0.0_f32), |(energy, peak), &sample| {
            (energy + sample * sample, peak.max(sample.abs()))
        });
    *power = (energy / samples.len() as f32).max(*power * decay);
    (target_rms / power.sqrt().max(target_rms / MAX_GAIN))
        .max(1.0)
        .min((0.98 / peak).max(1.0))
}

/// Fade over one hop, or take the settled path without per-sample gain math.
fn blend(dry: &Frame, wet: &mut Frame, mix: &mut f32, target: f32) {
    if *mix != target {
        let start = *mix;
        let step = (target - start) / HOP as f32;
        for (i, (&x, y)) in dry.iter().zip(wet.iter_mut()).enumerate() {
            *y = x + (start + (i + 1) as f32 * step) * (*y - x);
        }
        *mix = target;
    } else if target == 0.0 {
        *wet = *dry;
    } else if target < 1.0 {
        for (&x, y) in dry.iter().zip(wet) {
            *y = x + (*y - x) * target;
        }
    }
}
