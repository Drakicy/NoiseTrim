#[path = "localvqe/resample.rs"]
mod resample;

use std::{collections::VecDeque, ffi::c_void, ptr::NonNull};

use anyhow::{Context, Result, ensure};

use self::resample::{Downsample, Upsample};
use super::{Frame, HOP};

const BLOCK: usize = 128;
const MODEL_INPUT: usize = HOP / 3;
// The 160-sample capture chunks and 128-sample model blocks leave remainders
// that are multiples of 32. Reserve the largest remainder at 48 kHz.
const QUEUE_DELAY: usize = (BLOCK - 32) * 3;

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
    stereo: bool,
    microphone: Downsample,
    speaker: Downsample,
    output: Upsample,
    microphone_queue: VecDeque<f32>,
    speaker_queue: VecDeque<f32>,
    output_queue: VecDeque<f32>,
}

impl EchoCancellation {
    pub(crate) fn new(channels: u16) -> Result<Self> {
        ensure!(
            matches!(channels, 1 | 2),
            "LocalVQE expects a mono or stereo reference"
        );
        let mut output_queue = VecDeque::with_capacity(HOP + QUEUE_DELAY);
        output_queue.resize(QUEUE_DELAY, 0.0);
        Ok(Self {
            model: Model::new()?,
            stereo: channels == 2,
            microphone: Downsample::default(),
            speaker: Downsample::default(),
            output: Upsample::default(),
            microphone_queue: VecDeque::with_capacity(BLOCK + MODEL_INPUT),
            speaker_queue: VecDeque::with_capacity(BLOCK + MODEL_INPUT),
            output_queue,
        })
    }

    pub(crate) fn process(&mut self, reference: &[Frame; 2], mic: &Frame) -> Result<Frame> {
        let mono = if self.stereo {
            std::array::from_fn(|i| (reference[0][i] + reference[1][i]) * 0.5)
        } else {
            reference[0]
        };
        self.microphone_queue.extend(self.microphone.run(mic));
        self.speaker_queue.extend(self.speaker.run(&mono));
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
            let next = self.model.process(&microphone, &speaker)?;
            self.output
                .run(&next, |sample| self.output_queue.push_back(sample));
        }
        ensure!(
            self.output_queue.len() >= HOP,
            "LocalVQE output frame underflow"
        );
        let mut output = [0.0; HOP];
        for (dst, sample) in output.iter_mut().zip(self.output_queue.drain(..HOP)) {
            *dst = sample;
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::dsp::RATE;

    #[test]
    fn keeps_fixed_latency_across_the_capture_and_model_cadences() {
        let mut aec = EchoCancellation::new(2).unwrap();
        let mut output = Vec::new();
        for hop in 0..16 {
            let mut microphone = [0.0; HOP];
            if hop == 1 {
                microphone[0] = 0.5;
            }
            output.extend(aec.process(&[[0.0; HOP]; 2], &microphone).unwrap());
        }
        let peak = output
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.abs().total_cmp(&b.abs()))
            .unwrap()
            .0;
        assert_eq!(peak - HOP, 348);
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
        let mut aec = EchoCancellation::new(1).unwrap();
        let len = 11 * RATE;
        let reference: Vec<_> = (0..len).map(|i| far[i % far.len()]).collect();
        let voice: Vec<_> = (0..len)
            .map(|i| {
                i.checked_sub(6 * RATE)
                    .map_or(0.0, |j| local[j % local.len()])
            })
            .collect();
        let mut capture = Vec::with_capacity(len);
        let mut output = Vec::with_capacity(len);
        for (hop, far) in reference.as_chunks::<HOP>().0.iter().enumerate() {
            let microphone = std::array::from_fn(|i| {
                let i = hop * HOP + i;
                let echo = i.checked_sub(2016).map_or(0.0, |j| reference[j] * 0.28)
                    + i.checked_sub(2736).map_or(0.0, |j| reference[j] * 0.1);
                voice[i] + echo
            });
            capture.extend(microphone);
            output.extend(aec.process(&[*far, [0.0; HOP]], &microphone).unwrap());
        }
        let delay = 348;
        let echo_loss = 10.0
            * (power(&capture[4 * RATE..6 * RATE])
                / power(&output[4 * RATE + delay..6 * RATE + delay]))
            .log10();
        let local = &voice[7 * RATE..10 * RATE];
        let cleaned = &output[7 * RATE + delay..10 * RATE + delay];
        let projection: f64 = local
            .iter()
            .zip(cleaned)
            .map(|(&dry, &wet)| f64::from(dry) * f64::from(wet))
            .sum();
        let voice_gain = 20.0 * (projection / power(local)).abs().log10();
        eprintln!(
            "LocalVQE 2.7K: {echo_loss:.1} dB echo reduction and {voice_gain:+.1} dB local speech gain"
        );
        assert!(echo_loss > 8.0);
        assert!(voice_gain > -3.0);
    }
}
