//! Streaming DeepFilterNet 3 at its native 48 kHz rate.

use anyhow::{Result, anyhow, ensure};
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};

use super::{FULL_ATTENUATION_DB, Frame, HOP, RATE, tracked_input_gain};

pub const DELAY_HOPS: usize = 3;
const TARGET_RMS: f32 = 0.031_622_775; // −30 dBFS
const POWER_DECAY_PER_HOP: f32 = 0.986_28; // 6 dB/s at 100 hops/s

#[derive(Clone)]
pub struct Denoiser {
    model: DfTract,
    attenuation: f32,
    input_power: f32,
    delayed_inverse_gain: [f32; DELAY_HOPS],
}

impl Denoiser {
    pub fn new() -> Result<Self> {
        let model = DfTract::new(
            DfParams::default(),
            &RuntimeParams::default_with_ch(1).with_thresholds(-15.0, 1000.0, 1000.0),
        )
        .map_err(|error| anyhow!("Load DeepFilterNet 3: {error:#}"))?;
        ensure!(
            model.sr == RATE
                && model.hop_size == HOP
                && model.lookahead + (model.fft_size - HOP) / HOP == DELAY_HOPS,
            "Unexpected DeepFilterNet sample rate, hop, or delay"
        );
        Ok(Self {
            model,
            attenuation: FULL_ATTENUATION_DB as f32,
            input_power: 0.0,
            delayed_inverse_gain: [1.0; DELAY_HOPS],
        })
    }

    pub(super) fn attenuation(&self) -> f32 {
        self.attenuation
    }

    pub fn process(&mut self, input: &Frame, output: &mut Frame, attenuation: f32) -> Result<()> {
        if self.attenuation != attenuation {
            self.model.set_atten_lim(attenuation);
            self.attenuation = attenuation;
        }
        // DeepFilterNet's speech estimates depend on absolute input level.
        // Follow louder frames quickly and retain the estimate through word gaps.
        let gain = tracked_input_gain(
            input,
            &mut self.input_power,
            TARGET_RMS,
            POWER_DECAY_PER_HOP,
        );
        let conditioned = input.map(|sample| sample * gain);

        self.model
            .process(
                ArrayView2::from_shape((1, HOP), &conditioned)?,
                ArrayViewMut2::from_shape((1, HOP), output)?,
            )
            .map_err(|error| anyhow!("DeepFilterNet 3: {error:#}"))?;

        let inverse_gain = self.delayed_inverse_gain[0];
        self.delayed_inverse_gain.rotate_left(1);
        self.delayed_inverse_gain[DELAY_HOPS - 1] = gain.recip();
        for sample in output {
            *sample *= inverse_gain;
        }
        Ok(())
    }

    pub(super) fn reset_input_level(&mut self) {
        self.input_power = 0.0;
        self.delayed_inverse_gain.fill(1.0);
    }
}
