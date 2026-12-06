//! Silero VAD v6.3 with the upstream 16 kHz ONNX model and a pure Rust runtime.

use std::{f64::consts::PI, io::Cursor, sync::Arc};

use anyhow::{Context, Result, ensure};
use tract_onnx::prelude::*;

use super::{DELAY_SAMPLES, RATE, tracked_input_gain};

pub const CHUNK: usize = 512;
pub const FRAME_MS: u32 = CHUNK as u32 * 1_000 / 16_000;
pub const MIN_CLOSE_FRAMES: u32 = 1;
pub const MAX_CLOSE_FRAMES: u32 = 16;
pub(super) const DEFAULT_CLOSE_FRAMES: u32 = 6;
pub(super) const STRIDE: usize = 3;
pub(super) const FRAME_SAMPLES: usize = CHUNK * STRIDE;
pub(super) const ATTACK_SAMPLES: usize = RATE * 8 / 1_000;
const CONTEXT: usize = 64;
const TAPS: usize = 63;
const RELEASE_SAMPLES: usize = RATE * 16 / 1_000;
const FULL_GAIN: usize = ATTACK_SAMPLES * RELEASE_SAMPLES;
const TARGET_RMS: f32 = 0.025_119; // −32 dBFS
const POWER_DECAY_PER_CHUNK: f32 = 0.956_75; // 6 dB/s at one 32 ms chunk per decision
const MODEL: &[u8] = include_bytes!("silero_vad_16k_op15.onnx");

#[derive(Clone)]
pub struct Detector {
    model: Arc<TypedRunnableModel<TypedModel>>,
    state: TValue,
    context: [f32; CONTEXT],
    input_power: f32,
}

impl Detector {
    pub fn new() -> Result<Self> {
        let model = tract_onnx::onnx()
            .model_for_read(&mut Cursor::new(MODEL))?
            .with_input_fact(0, f32::fact([1, CONTEXT + CHUNK]).into())?
            .with_input_fact(1, f32::fact([2, 1, 128]).into())?
            .with_input_fact(2, i64::scalar_fact().into())?
            .into_optimized()
            .context("Optimize Silero VAD")?
            .into_runnable()?;
        Ok(Self {
            model: Arc::new(model),
            state: Tensor::zero::<f32>(&[2, 1, 128])?.into(),
            context: [0.0; CONTEXT],
            input_power: 0.0,
        })
    }

    pub fn reset(&mut self) -> Result<()> {
        self.state = Tensor::zero::<f32>(&[2, 1, 128])?.into();
        self.context.fill(0.0);
        self.input_power = 0.0;
        Ok(())
    }

    pub fn probability(&mut self, samples: &[f32; CHUNK]) -> Result<f32> {
        // Boost quiet input for the detector alone, preserving the output audio level.
        let gain = tracked_input_gain(
            samples,
            &mut self.input_power,
            TARGET_RMS,
            POWER_DECAY_PER_CHUNK,
        );
        let mut window = [0.0; CONTEXT + CHUNK];
        window[..CONTEXT].copy_from_slice(&self.context);
        for (target, &sample) in window[CONTEXT..].iter_mut().zip(samples) {
            *target = sample * gain;
        }
        let audio = Tensor::from_shape(&[1, window.len()], &window)?;
        let mut outputs = self
            .model
            .run(tvec!(
                audio.into(),
                self.state.clone(),
                tensor0(16_000_i64).into()
            ))
            .context("Run Silero VAD")?;
        self.state = outputs.remove(1);
        let probability = outputs[0].as_slice::<f32>()?[0];
        ensure!(
            probability.is_finite(),
            "Silero returned a non-finite probability"
        );
        self.context.copy_from_slice(&window[CHUNK..]);
        Ok(probability.clamp(0.0, 1.0))
    }
}

/// A low-pass FIR evaluated only once per three input samples.
#[derive(Clone)]
pub struct Decimator {
    kernel: [f32; TAPS],
    history: [f32; TAPS],
    write: usize,
    phase: usize,
}

impl Default for Decimator {
    fn default() -> Self {
        // 6.8 kHz leaves a transition band below the 8 kHz Nyquist frequency.
        let cutoff = 6_800.0 / 48_000.0;
        let mut kernel = std::array::from_fn(|i| {
            let x = i as f64 - (TAPS - 1) as f64 / 2.0;
            let phase = 2.0 * PI * cutoff * x;
            let sinc = if x == 0.0 { 1.0 } else { phase.sin() / phase };
            let window = 0.54 - 0.46 * (2.0 * PI * i as f64 / (TAPS - 1) as f64).cos();
            (2.0 * cutoff * sinc * window) as f32
        });
        let sum: f32 = kernel.iter().sum();
        kernel.iter_mut().for_each(|tap| *tap /= sum);
        Self {
            kernel,
            history: [0.0; TAPS],
            write: 0,
            phase: 0,
        }
    }
}

impl Decimator {
    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.write = 0;
        self.phase = 0;
    }

    pub fn push(&mut self, sample: f32) -> Option<f32> {
        self.history[self.write] = sample;
        self.write = (self.write + 1) % TAPS;
        self.phase = (self.phase + 1) % STRIDE;
        if self.phase != 0 {
            return None;
        }
        let history = self.history[self.write..]
            .iter()
            .chain(&self.history[..self.write]);
        Some(history.zip(self.kernel).map(|(&x, h)| x * h).sum())
    }
}

#[derive(Clone, Default)]
pub struct Gate {
    open: bool,
    quiet_frames: u32,
    opening_wait: usize,
    closing_wait: usize,
    buffered_speech: usize,
    gain: usize,
}

fn speech_padding_samples(score: f32, threshold: f32, hysteresis: f32) -> usize {
    let fraction = (1.0 - (threshold - score) / hysteresis).clamp(0.0, 1.0);
    (FRAME_SAMPLES as f32 * fraction).round() as usize
}

impl Gate {
    pub fn update(
        &mut self,
        probability: f32,
        previous_probability: f32,
        threshold: f32,
        close_frames: u32,
    ) {
        let close_threshold = (threshold - 0.15).max(0.01);
        let hysteresis = threshold - close_threshold;
        let active_threshold = if self.open || self.closing_wait != 0 {
            close_threshold
        } else {
            threshold
        };
        if probability >= active_threshold {
            if !self.open && self.buffered_speech == 0 && self.closing_wait == 0 {
                let lead_in = speech_padding_samples(previous_probability, threshold, hysteresis);
                self.opening_wait = FRAME_SAMPLES - lead_in;
            }
            self.open = true;
            self.quiet_frames = 0;
            self.closing_wait = 0;
            self.buffered_speech = DELAY_SAMPLES;
        } else if self.open {
            if self.quiet_frames == 0 {
                self.closing_wait =
                    speech_padding_samples(probability, close_threshold, hysteresis);
            }
            self.quiet_frames += 1;
            if self.quiet_frames >= close_frames {
                self.open = false;
                self.quiet_frames = 0;
            }
        }
    }

    pub(super) fn at_unity(&self) -> bool {
        self.gain == FULL_GAIN
    }

    pub fn next_gain(&mut self, enabled: bool) -> f32 {
        // A short hold can expire while an accepted speech frame is still buffered.
        let holding = self.open || self.buffered_speech != 0;
        let open = !enabled || ((holding || self.closing_wait != 0) && self.opening_wait == 0);
        self.opening_wait = self.opening_wait.saturating_sub(1);
        self.closing_wait = self.closing_wait.saturating_sub(usize::from(!holding));
        self.buffered_speech = self.buffered_speech.saturating_sub(1);
        // Integer steps reach unity and silence exactly, including after a reversal.
        self.gain = if open {
            (self.gain + RELEASE_SAMPLES).min(FULL_GAIN)
        } else {
            self.gain.saturating_sub(ATTACK_SAMPLES)
        };
        self.gain as f32 / FULL_GAIN as f32
    }

    pub fn reset_decision(&mut self) {
        self.quiet_frames = 0;
        self.open = false;
        self.opening_wait = 0;
        self.closing_wait = 0;
        self.buffered_speech = 0;
    }
}
