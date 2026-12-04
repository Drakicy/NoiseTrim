//! Streaming DPDFNet-2 at its native 48 kHz rate.

use std::{io::Cursor, sync::Arc};

use anyhow::{Context, Result, ensure};
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex, num_complex::Complex32};
use tract_onnx::prelude::*;

use super::{Frame, HOP, RATE, tracked_input_gain};

// The exported graph delays four spectra. The streaming STFT adds one hop.
pub(super) const DELAY_HOPS: usize = 5;
const WINDOW: usize = 2 * HOP;
const BINS: usize = HOP + 1;
const TARGET_RMS: f32 = 0.031_622_775; // −30 dBFS
const POWER_DECAY_PER_HOP: f32 = 0.986_28; // 6 dB/s at 100 hops/s
const MODEL: &[u8] = include_bytes!("dpdfnet2_48khz_hr.onnx");

#[derive(Clone)]
pub(super) struct Denoiser {
    model: Arc<TypedRunnableModel<TypedModel>>,
    initial_state: TValue,
    state: TValue,
    analysis: Arc<dyn RealToComplex<f32>>,
    synthesis: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<Complex32>,
    window: [f32; WINDOW],
    input_history: Frame,
    overlap: Frame,
    input_power: f32,
    inverse_gain: [f32; DELAY_HOPS],
}

impl Denoiser {
    pub(super) fn new() -> Result<Self> {
        let onnx = tract_onnx::onnx();
        let proto = onnx
            .proto_model_for_read(&mut Cursor::new(MODEL))
            .context("Read DPDFNet-2 ONNX")?;
        let metadata = |key| {
            proto
                .metadata_props
                .iter()
                .find(|property| property.key == key)
                .map(|property| property.value.as_str())
                .with_context(|| format!("Missing DPDFNet-2 metadata {key}"))
        };
        ensure!(
            metadata("sample_rate")?.parse::<usize>()? == RATE
                && metadata("n_fft")?.parse::<usize>()? == WINDOW
                && metadata("hop_length")?.parse::<usize>()? == HOP
                && metadata("window_type")? == "vorbis",
            "Unexpected DPDFNet-2 analysis settings"
        );
        let state_size = metadata("state_size")?.parse::<usize>()?;
        let mut initial = Vec::new();
        for (size_key, init_key) in [
            ("erb_norm_state_size", "erb_norm_init"),
            ("spec_norm_state_size", "spec_norm_init"),
        ] {
            let size = metadata(size_key)?.parse::<usize>()?;
            let values = metadata(init_key)?
                .split(',')
                .map(str::parse::<f32>)
                .collect::<Result<Vec<_>, _>>()?;
            ensure!(values.len() == size, "Invalid DPDFNet-2 state {init_key}");
            initial.extend(values);
        }
        ensure!(initial.len() <= state_size, "Invalid DPDFNet-2 state size");
        initial.resize(state_size, 0.0);
        let initial_state: TValue = Tensor::from_shape(&[state_size], &initial)?.into();
        let model = onnx
            .model_for_proto_model(&proto)?
            .with_input_fact(0, f32::fact([1, 1, BINS, 2]).into())?
            .with_input_fact(1, f32::fact([state_size]).into())?
            .into_optimized()
            .context("Optimize DPDFNet-2")?
            .into_runnable()?;
        let mut planner = RealFftPlanner::<f32>::new();
        let analysis = planner.plan_fft_forward(WINDOW);
        let synthesis = planner.plan_fft_inverse(WINDOW);
        let scratch =
            vec![Complex32::default(); analysis.get_scratch_len().max(synthesis.get_scratch_len())];
        let window = std::array::from_fn(|i| {
            let phase = std::f64::consts::PI * (i as f64 + 0.5) / WINDOW as f64;
            (std::f64::consts::FRAC_PI_2 * phase.sin().powi(2)).sin() as f32
        });
        Ok(Self {
            model: Arc::new(model),
            state: initial_state.clone(),
            initial_state,
            analysis,
            synthesis,
            scratch,
            window,
            input_history: [0.0; HOP],
            overlap: [0.0; HOP],
            input_power: 0.0,
            inverse_gain: [1.0; DELAY_HOPS],
        })
    }

    pub(super) fn reset(&mut self) {
        self.state = self.initial_state.clone();
        self.input_history.fill(0.0);
        self.overlap.fill(0.0);
        self.input_power = 0.0;
        self.inverse_gain.fill(1.0);
    }

    pub(super) fn process(&mut self, input: &Frame, output: &mut Frame) -> Result<()> {
        let gain = tracked_input_gain(
            input,
            &mut self.input_power,
            TARGET_RMS,
            POWER_DECAY_PER_HOP,
        );
        let mut samples = [0.0; WINDOW];
        samples[..HOP].copy_from_slice(&self.input_history);
        self.input_history = input.map(|sample| sample * gain);
        samples[HOP..].copy_from_slice(&self.input_history);
        for (sample, &window) in samples.iter_mut().zip(&self.window) {
            *sample *= window;
        }

        let mut spectrum = [Complex32::default(); BINS];
        self.analysis
            .process_with_scratch(&mut samples, &mut spectrum, &mut self.scratch)?;
        let packed: [f32; BINS * 2] = std::array::from_fn(|i| {
            if i % 2 == 0 {
                spectrum[i / 2].re
            } else {
                spectrum[i / 2].im
            }
        });
        let spec = Tensor::from_shape(&[1, 1, BINS, 2], &packed)?;
        let mut result = self
            .model
            .run(tvec!(spec.into(), self.state.clone()))
            .context("Run DPDFNet-2")?;
        self.state = result.remove(1);
        let enhanced = result[0].as_slice::<f32>()?;
        for (bin, &[real, imaginary]) in spectrum.iter_mut().zip(enhanced.as_chunks::<2>().0) {
            *bin = Complex32::new(real, imaginary);
        }
        // A real inverse FFT uses only the real parts at DC and Nyquist.
        spectrum[0].im = 0.0;
        spectrum[BINS - 1].im = 0.0;
        self.synthesis
            .process_with_scratch(&mut spectrum, &mut samples, &mut self.scratch)?;

        let inverse = self.inverse_gain[0] / WINDOW as f32;
        self.inverse_gain.rotate_left(1);
        self.inverse_gain[DELAY_HOPS - 1] = gain.recip();
        for (i, sample) in output.iter_mut().enumerate() {
            *sample = (samples[i] * self.window[i] + self.overlap[i]) * inverse;
            self.overlap[i] = samples[HOP + i] * self.window[HOP + i];
        }
        Ok(())
    }
}
