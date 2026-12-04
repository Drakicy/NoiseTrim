pub mod butterworth;
mod deepfilternet;
mod dpdfnet;
pub mod silero;

use anyhow::Result;
use serde::{Deserialize, Deserializer, Serialize};

use self::{
    butterworth::HighPass,
    silero::{
        ATTACK_SAMPLES, CHUNK, DEFAULT_CLOSE_FRAMES, Decimator, Detector, FRAME_SAMPLES, Gate,
        MAX_CLOSE_FRAMES, MIN_CLOSE_FRAMES,
    },
};

pub const RATE: usize = 48_000;
pub const HOP: usize = 480;
pub const DELAY_SAMPLES: usize = 2 * FRAME_SAMPLES + ATTACK_SAMPLES;
pub const FLOOR_DB: f32 = -72.0;
pub const FULL_ATTENUATION_DB: i32 = 100;
pub const MIN_GAIN_DB: i32 = -24;
pub const MAX_GAIN_DB: i32 = 24;
const DENOISER_RESTART_HOPS: usize = 12;
pub type Frame = [f32; HOP];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoiseReductionMode {
    Performance,
    #[default]
    Quality,
}

impl NoiseReductionMode {
    fn delay_hops(self) -> usize {
        match self {
            Self::Performance => deepfilternet::DELAY_HOPS,
            Self::Quality => dpdfnet::DELAY_HOPS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    pub input_gain_db: i32,
    pub high_pass: bool,
    pub cutoff: f32,
    pub denoise: bool,
    pub noise_mode: NoiseReductionMode,
    #[serde(deserialize_with = "deserialize_decibels::<_, FULL_ATTENUATION_DB>")]
    pub attenuation: i32,
    pub gate: bool,
    pub threshold: f32,
    pub close_frames: u32,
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
            noise_mode: NoiseReductionMode::default(),
            attenuation: FULL_ATTENUATION_DB,
            gate: true,
            threshold: 0.60,
            close_frames: DEFAULT_CLOSE_FRAMES,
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
        self.threshold = finite_or(self.threshold, defaults.threshold).clamp(0.20, 0.85);
        self.close_frames = self.close_frames.clamp(MIN_CLOSE_FRAMES, MAX_CLOSE_FRAMES);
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
    pub probability: Option<f32>,
}

impl Default for Levels {
    fn default() -> Self {
        Self {
            stages: [[FLOOR_DB; 2]; 3],
            probability: None,
        }
    }
}

pub fn rms(samples: &[f32]) -> f32 {
    db_from_power(samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32)
}

pub fn db_from_power(power: f32) -> f32 {
    (10.0 * power.max(1e-10).log10()).clamp(FLOOR_DB, 0.0)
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
enum Denoiser {
    Performance(Box<deepfilternet::Denoiser>),
    Quality(Box<dpdfnet::Denoiser>),
}

impl Denoiser {
    fn new(mode: NoiseReductionMode) -> Result<Self> {
        Ok(match mode {
            NoiseReductionMode::Performance => {
                Self::Performance(Box::new(deepfilternet::Denoiser::new()?))
            }
            NoiseReductionMode::Quality => Self::Quality(Box::new(dpdfnet::Denoiser::new()?)),
        })
    }

    fn mode(&self) -> NoiseReductionMode {
        match self {
            Self::Performance(_) => NoiseReductionMode::Performance,
            Self::Quality(_) => NoiseReductionMode::Quality,
        }
    }

    fn reset(&mut self) {
        match self {
            Self::Performance(model) => model.reset(),
            Self::Quality(model) => model.reset(),
        }
    }

    fn process(&mut self, input: &Frame, output: &mut Frame) -> Result<()> {
        match self {
            Self::Performance(model) => model.process(input, output),
            Self::Quality(model) => model.process(input, output),
        }
    }
}

#[derive(Clone)]
pub struct Pipeline {
    input_gain: Gain,
    high_pass: HighPass,
    high_pass_mix: f32,
    dry_delay: Delay,
    denoiser: Denoiser,
    denoiser_mix: f32,
    denoiser_warmup: usize,
    vad_delay: Option<Delay>,
    detector: Detector,
    decimator: Decimator,
    vad_buffer: [f32; CHUNK],
    vad_fill: usize,
    last_probability: Option<f32>,
    gate: Gate,
    gate_was_enabled: bool,
    output_gain: Gain,
}

impl Pipeline {
    /// Build on the worker that will run inference.
    pub fn new(params: Params) -> Result<Self> {
        let params = params.sanitized();
        let delay_hops = params.noise_mode.delay_hops();
        let denoiser_delay = delay_hops * HOP;
        Ok(Self {
            input_gain: Gain::new(params.input_gain_db),
            high_pass: HighPass::new(params.cutoff),
            high_pass_mix: f32::from(params.high_pass),
            dry_delay: Delay::new(denoiser_delay),
            denoiser: Denoiser::new(params.noise_mode)?,
            denoiser_mix: 0.0,
            denoiser_warmup: delay_hops,
            vad_delay: params
                .gate
                .then(|| Delay::new(DELAY_SAMPLES - denoiser_delay)),
            detector: Detector::new()?,
            decimator: Decimator::default(),
            vad_buffer: [0.0; CHUNK],
            vad_fill: 0,
            last_probability: None,
            gate: Gate::default(),
            gate_was_enabled: params.gate,
            output_gain: Gain::new(params.output_gain_db),
        })
    }

    pub(crate) fn for_capture(&self, gate_enabled: bool) -> Self {
        let mut pipeline = self.clone();
        pipeline.vad_delay =
            gate_enabled.then(|| Delay::new(DELAY_SAMPLES - self.dry_delay.samples.len()));
        pipeline.gate_was_enabled = gate_enabled;
        pipeline
    }

    pub(crate) fn needs_gate_buffer(&self, gate_enabled: bool) -> bool {
        gate_enabled && self.vad_delay.is_none()
    }

    pub(crate) fn noise_mode(&self) -> NoiseReductionMode {
        self.denoiser.mode()
    }

    pub fn delay_samples(&self) -> usize {
        if self.vad_delay.is_some() {
            DELAY_SAMPLES
        } else {
            self.dry_delay.samples.len()
        }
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

        if params.gate != self.gate_was_enabled {
            self.detector.reset()?;
            self.decimator.reset();
            self.vad_fill = 0;
            self.last_probability = None;
            self.gate.reset_decision();
            self.gate_was_enabled = params.gate;
        }

        let gate_input = if let Some(delay) = &mut self.vad_delay {
            delay.push(denoised)
        } else {
            denoised
        };
        let mut output = gate_input;
        if self.vad_delay.is_some() && (params.gate || !self.gate.at_unity()) {
            // Detect speech before denoising so the gate can open on the first syllable.
            for (incoming, sample) in filtered.into_iter().zip(&mut output) {
                *sample = (*sample * self.gate.next_gain(params.gate)).clamp(-1.0, 1.0);
                // A frame decision can affect the output starting at the next sample.
                if params.gate {
                    self.push_vad(incoming, params.threshold, params.close_frames)?;
                }
            }
        } else {
            output = gate_input.map(|sample| sample.clamp(-1.0, 1.0));
        }

        let levels = if measure {
            Levels {
                stages: [
                    [rms(&input), rms(&filtered)],
                    [rms(&dry), rms(&denoised)],
                    [rms(&gate_input), rms(&output)],
                ],
                probability: self.last_probability,
            }
        } else {
            Levels::default()
        };
        self.output_gain.apply(&mut output, params.output_gain_db);
        Ok((output, levels))
    }

    fn push_vad(&mut self, sample: f32, threshold: f32, close_frames: u32) -> Result<()> {
        if let Some(decimated) = self.decimator.push(sample) {
            self.vad_buffer[self.vad_fill] = decimated;
            self.vad_fill += 1;
            if self.vad_fill == CHUNK {
                let probability = self.detector.probability(&self.vad_buffer)?;
                let previous_probability = self.last_probability.unwrap_or_default();
                self.gate
                    .update(probability, previous_probability, threshold, close_frames);
                self.last_probability = Some(probability);
                self.vad_fill = 0;
            }
        }
        Ok(())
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
