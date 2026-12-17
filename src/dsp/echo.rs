#[path = "localvqe/resample.rs"]
mod resample;

use std::{collections::VecDeque, ffi::c_void, ptr::NonNull};

use anyhow::{Context, Result, ensure};

use self::resample::{Downsample, FILTER_DELAY, Upsample};
use super::{Delay, Frame, HOP};

const BLOCK: usize = 128;
const MODEL_INPUT: usize = HOP / 3;
// The 160-sample capture chunks and 128-sample model blocks leave remainders
// that are multiples of 32. Reserve the largest remainder at 48 kHz.
const QUEUE_DELAY: usize = (BLOCK - 32) * 3;
const MIC_DELAY: usize = QUEUE_DELAY + 2 * FILTER_DELAY;

unsafe extern "C" {
    fn noisetrim_localvqe_create() -> *mut c_void;
    fn noisetrim_localvqe_destroy(engine: *mut c_void);
    fn noisetrim_localvqe_process(
        engine: *mut c_void,
        microphone: *const f32,
        speaker: *const f32,
        output: *mut f32,
    ) -> i32;
}

struct Model(NonNull<c_void>);

impl Model {
    fn new() -> Result<Self> {
        // SAFETY: the native constructor takes no inputs and returns an owned
        // context or null on allocation failure.
        NonNull::new(unsafe { noisetrim_localvqe_create() })
            .map(Self)
            .context("Initialize LocalVQE echo cancellation")
    }

    fn process(
        &mut self,
        microphone: &[f32; BLOCK],
        speaker: &[f32; BLOCK],
    ) -> Result<[f32; BLOCK]> {
        let mut output = [0.0; BLOCK];
        // SAFETY: the context is live and exclusively borrowed. Each pointer
        // refers to a distinct buffer of one native block.
        let status = unsafe {
            noisetrim_localvqe_process(
                self.0.as_ptr(),
                microphone.as_ptr(),
                speaker.as_ptr(),
                output.as_mut_ptr(),
            )
        };
        ensure!(
            status == 0 && output.iter().all(|sample| sample.is_finite()),
            "LocalVQE could not process the microphone block"
        );
        Ok(output)
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns the context and frees it once.
        unsafe { noisetrim_localvqe_destroy(self.0.as_ptr()) };
    }
}

pub(crate) struct EchoCancellation {
    model: Model,
    microphone: Downsample,
    speaker: Downsample,
    echo: Upsample,
    dry: Delay,
    microphone_queue: VecDeque<f32>,
    speaker_queue: VecDeque<f32>,
    echo_queue: VecDeque<f32>,
}

impl EchoCancellation {
    pub(crate) fn new() -> Result<Self> {
        let mut echo_queue = VecDeque::with_capacity(HOP + QUEUE_DELAY);
        echo_queue.resize(QUEUE_DELAY, 0.0);
        Ok(Self {
            model: Model::new()?,
            microphone: Downsample::default(),
            speaker: Downsample::default(),
            echo: Upsample::default(),
            dry: Delay::new(MIC_DELAY),
            microphone_queue: VecDeque::with_capacity(BLOCK + MODEL_INPUT),
            speaker_queue: VecDeque::with_capacity(BLOCK + MODEL_INPUT),
            echo_queue,
        })
    }

    pub(crate) fn process(&mut self, reference: &Frame, mic: &Frame) -> Result<Frame> {
        self.microphone_queue.extend(self.microphone.run(mic));
        self.speaker_queue.extend(self.speaker.run(reference));
        while self.microphone_queue.len() >= BLOCK {
            let mut microphone = [0.0; BLOCK];
            let mut speaker = [0.0; BLOCK];
            for (dst, sample) in microphone
                .iter_mut()
                .zip(self.microphone_queue.drain(..BLOCK))
            {
                *dst = sample;
            }
            for (dst, sample) in speaker.iter_mut().zip(self.speaker_queue.drain(..BLOCK)) {
                *dst = sample;
            }
            let residual = self.model.process(&microphone, &speaker)?;
            // Recover the echo estimate from the model's 16 kHz residual.
            let echo: [f32; BLOCK] = std::array::from_fn(|i| microphone[i] - residual[i]);
            self.echo
                .run(&echo, |sample| self.echo_queue.push_back(sample));
        }
        ensure!(
            self.echo_queue.len() >= HOP,
            "LocalVQE output frame underflow"
        );
        let mut output = self.dry.push(*mic);
        for (sample, echo) in output.iter_mut().zip(self.echo_queue.drain(..HOP)) {
            *sample -= echo;
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use std::{f64::consts::TAU, io::Cursor};

    use super::*;
    use crate::dsp::RATE;

    #[test]
    fn silent_reference_preserves_full_band_at_fixed_latency() {
        let microphone: Vec<_> = (0..16 * HOP)
            .map(|i| (0.25 * (TAU * 10_000.0 * i as f64 / RATE as f64).sin()) as f32)
            .collect();
        let mut aec = EchoCancellation::new().unwrap();
        let mut output = Vec::new();
        for frame in microphone.as_chunks::<HOP>().0 {
            output.extend(aec.process(&[0.0; HOP], frame).unwrap());
        }
        let delay = 348;
        assert_eq!(output[..delay], [0.0; 348]);
        assert_eq!(output[delay..], microphone[..microphone.len() - delay]);
    }

    fn power(samples: &[f32]) -> f64 {
        samples
            .iter()
            .map(|&sample| f64::from(sample).powi(2))
            .sum()
    }

    fn speech(bytes: &[u8], dbfs: f64) -> Vec<f32> {
        let mut samples: Vec<_> = hound::WavReader::new(Cursor::new(bytes))
            .unwrap()
            .into_samples::<i16>()
            .map(|sample| f32::from(sample.unwrap()) / 32768.0)
            .collect();
        let rms = (power(&samples) / samples.len() as f64).sqrt();
        let gain = (10.0_f64.powf(dbfs / 20.0) / rms) as f32;
        samples.iter_mut().for_each(|sample| *sample *= gain);
        samples
    }

    #[test]
    fn reduces_echo_without_erasing_quiet_overlapping_speech() {
        let local = speech(
            include_bytes!("../../tests/fixtures/voicebank/clean/p257_009.wav"),
            -40.0,
        );
        let far = speech(
            include_bytes!("../../tests/fixtures/voicebank/clean/p226_004.wav"),
            -16.0,
        );
        let mut aec = EchoCancellation::new().unwrap();
        let len = 11 * RATE;
        let reference: Vec<_> = (0..len).map(|i| far[i % far.len()]).collect();
        let voice: Vec<_> = (0..len)
            .map(|i| {
                i.checked_sub(6 * RATE)
                    .map_or(0.0, |j| local[j % local.len()])
            })
            .collect();
        let treble: Vec<_> = (0..len)
            .map(|i| {
                if i < 6 * RATE {
                    0.0
                } else {
                    (0.015 * (TAU * 10_000.0 * i as f64 / RATE as f64).sin()) as f32
                }
            })
            .collect();
        let mut capture = Vec::with_capacity(len);
        let mut output = Vec::with_capacity(len);
        for (hop, far) in reference.as_chunks::<HOP>().0.iter().enumerate() {
            let microphone = std::array::from_fn(|i| {
                let i = hop * HOP + i;
                let echo = i.checked_sub(2016).map_or(0.0, |j| reference[j] * 0.28)
                    + i.checked_sub(2736).map_or(0.0, |j| reference[j] * 0.1);
                voice[i] + treble[i] + echo
            });
            capture.extend(microphone);
            output.extend(aec.process(far, &microphone).unwrap());
        }
        let delay = MIC_DELAY;
        let echo_loss = 10.0
            * (power(&capture[4 * RATE..6 * RATE])
                / power(&output[4 * RATE + delay..6 * RATE + delay]))
            .log10();
        let cleaned = &output[7 * RATE + delay..10 * RATE + delay];
        let projected_gain = |original: &[f32]| {
            let projection: f64 = original
                .iter()
                .zip(cleaned)
                .map(|(&dry, &wet)| f64::from(dry) * f64::from(wet))
                .sum();
            20.0 * (projection / power(original)).abs().log10()
        };
        let voice_gain = projected_gain(&voice[7 * RATE..10 * RATE]);
        let treble_gain = projected_gain(&treble[7 * RATE..10 * RATE]);
        eprintln!(
            "LocalVQE 2.7K: {echo_loss:.1} dB echo reduction, {voice_gain:+.2} dB speech gain, {treble_gain:+.2} dB at 10 kHz"
        );
        assert!(echo_loss > 8.0);
        assert!(voice_gain > -3.0);
        assert!(treble_gain.abs() < 0.1);
    }
}
