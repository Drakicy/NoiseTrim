use anyhow::{Result, anyhow};
use sonora::config::{EchoCanceller, EchoCanceller3Config};
use sonora::{AudioProcessing, Config, StreamConfig};

use super::{Frame, HOP, RATE};

const COMFORT_NOISE_FLOOR_DBFS: f32 = -100.0;

pub(crate) struct EchoCancellation {
    engine: AudioProcessing,
    channels: usize,
    render_output: [Frame; 2],
}

impl EchoCancellation {
    pub(crate) fn new(channels: u16) -> Self {
        let config = Config {
            echo_canceller: Some(EchoCanceller {
                enforce_high_pass_filtering: false,
                ..Default::default()
            }),
            ..Default::default()
        };
        // Sonora accepts one custom preset, so start with its defaults for the render format.
        let mut aec_config = if channels > 1 {
            EchoCanceller3Config::create_default_multichannel_config()
        } else {
            EchoCanceller3Config::default()
        };
        aec_config.comfort_noise.noise_floor_dbfs = COMFORT_NOISE_FLOOR_DBFS;
        let engine = AudioProcessing::builder()
            .config(config)
            .echo_canceller3_config(aec_config)
            .capture_config(StreamConfig::new(RATE as u32, 1))
            .render_config(StreamConfig::new(RATE as u32, channels))
            .build();
        Self {
            engine,
            channels: usize::from(channels),
            render_output: [[0.0; HOP]; 2],
        }
    }

    pub(crate) fn process(&mut self, reference: &[Frame; 2], mic: &Frame) -> Result<Frame> {
        let render: [&[f32]; 2] = [&reference[0], &reference[1]];
        let [left, right] = &mut self.render_output;
        let mut render_out: [&mut [f32]; 2] = [left, right];
        self.engine
            .process_render_f32(&render[..self.channels], &mut render_out[..self.channels])
            .map_err(|error| anyhow!("Feed the echo reference: {error:?}"))?;
        self.engine
            .set_stream_delay_ms(0)
            .map_err(|error| anyhow!("Set the echo reference timing: {error:?}"))?;
        let mut cleaned = [0.0; HOP];
        self.engine
            .process_capture_f32(&[mic], &mut [&mut cleaned])
            .map_err(|error| anyhow!("Cancel microphone echo: {error:?}"))?;
        Ok(cleaned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaker_reference_reduces_echo_and_preserves_local_speech() {
        let speech: Vec<_> = hound::WavReader::new(std::io::Cursor::new(include_bytes!(
            "../../tests/fixtures/speech.wav"
        )))
        .unwrap()
        .into_samples::<i16>()
        .map(|sample| f32::from(sample.unwrap()) / 32768.0)
        .collect();
        let mut echo = EchoCancellation::new(1);
        let mut input_power = 0.0f64;
        let mut residual_power = 0.0f64;
        let mut speech_power = 0.0f64;
        let mut cleaned_power = 0.0f64;
        let delay = 2_880;
        for hop in 0..700 {
            let speaker = |i: usize| {
                if i < 500 * HOP {
                    speech[i % speech.len()] * 0.65
                } else {
                    0.0
                }
            };
            let reference = std::array::from_fn(|i| speaker(hop * HOP + i));
            let mic = std::array::from_fn(|i| {
                let index = hop * HOP + i;
                let leakage = index.checked_sub(delay).map_or(0.0, |j| speaker(j) * 0.35);
                if hop >= 500 {
                    leakage + speech[(index + 7_000) % speech.len()] * 0.2
                } else {
                    leakage
                }
            });
            let cleaned = echo.process(&[reference, [0.0; HOP]], &mic).unwrap();
            if (300..490).contains(&hop) {
                input_power += mic.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>();
                residual_power += cleaned.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>();
            }
            if hop >= 580 {
                speech_power += mic.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>();
                cleaned_power += cleaned.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>();
            }
        }
        let attenuation = 10.0 * (input_power / residual_power).log10();
        let speech_change = 10.0 * (cleaned_power / speech_power).log10();
        eprintln!("AEC echo attenuation {attenuation:.1} dB, local speech {speech_change:+.1} dB");
        assert!(attenuation > 10.0);
        assert!(speech_change > -3.0);
    }
}
