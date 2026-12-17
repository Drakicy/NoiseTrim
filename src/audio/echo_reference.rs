use std::{collections::VecDeque, time::Duration};

#[cfg(any(target_os = "windows", target_os = "linux"))]
use cpal::HostId;

use super::*;
use crate::dsp::echo::EchoCancellation;

/// Opens the selected speaker reference while microphone capture is running.
#[derive(Default)]
pub(super) struct EchoReference {
    current: Option<ReferenceStream>,
    next_check: Option<Instant>,
}

impl EchoReference {
    pub(super) fn update(
        &mut self,
        enabled: bool,
        selected_speaker: Option<&str>,
        output: Option<&str>,
        now: Instant,
    ) {
        if !enabled {
            *self = Self::default();
            return;
        }
        if self.next_check.is_some_and(|check| now < check) {
            return;
        }
        self.next_check = Some(now + Duration::from_secs(1));
        let speaker = match selected_speaker {
            Some(id) => device(id, false).ok(),
            None => cpal::default_host().default_output_device(),
        };
        let usable = speaker.and_then(|speaker| {
            let id = speaker.id().ok()?;
            (supports(&id)
                && selectable(&id, false)
                && !output.is_some_and(|out| id.to_string() == out))
            .then_some((speaker, id))
        });
        let Some((speaker, id)) = usable else {
            self.current = None;
            return;
        };
        if self
            .current
            .as_ref()
            .is_some_and(|stream| stream.speaker == id)
        {
            return;
        }
        self.current = None;
        self.current = ReferenceStream::open(speaker, id).ok();
    }

    pub(super) fn ready(&self) -> bool {
        self.current.is_some()
    }

    pub(super) fn process(&mut self, mic: &Frame) -> Option<Frame> {
        let reference = self.current.as_mut()?;
        if reference.errors.try_recv().is_ok() {
            self.current = None;
            return None;
        }
        match reference.process(mic) {
            Ok(cleaned) => Some(cleaned),
            Err(error) => {
                eprintln!("Echo cancellation paused: {error:#}");
                self.current = None;
                None
            }
        }
    }
}

struct ReferenceStream {
    _stream: Stream,
    speaker: DeviceId,
    input: Consumer<f32>,
    errors: Receiver<()>,
    resampler: Option<ReferenceResampler>,
    echo: EchoCancellation,
}

impl ReferenceStream {
    fn open(speaker: Device, id: DeviceId) -> Result<Self> {
        let (monitor, supported) = reference_device(speaker, &id)?;
        let rate = supported.sample_rate() as usize;
        ensure!(
            rate >= 8_000 && supported.channels() > 0,
            "Unsupported speaker reference format"
        );
        let resampler = (rate != RATE)
            .then(|| ReferenceResampler::new(rate))
            .transpose()?;
        let (producer, input) = RingBuffer::new(rate / 4);
        let (send_error, errors) = mpsc::sync_channel(1);
        let config = stream_config(&monitor, &supported);
        let echo = EchoCancellation::new()?;
        let stream = pcm_format!(
            supported.sample_format(),
            reference_capture,
            &monitor,
            config,
            producer,
            send_error
        )?;
        Ok(Self {
            _stream: stream,
            speaker: id,
            input,
            errors,
            resampler,
            echo,
        })
    }

    fn process(&mut self, mic: &Frame) -> Result<Frame> {
        let chunk = self
            .resampler
            .as_ref()
            .map_or(HOP, |resampler| resampler.input.len());
        let available = self.input.slots();
        if available > 6 * chunk {
            self.input.read_chunk(available - 2 * chunk)?.commit_all();
            if let Some(resampler) = &mut self.resampler {
                resampler.decoded.clear();
            }
        }
        // Some loopback drivers stop supplying frames during digital silence.
        let mut render = [0.0; HOP];
        if let Some(resampler) = &mut self.resampler {
            resampler.read(&mut self.input, &mut render)?;
        } else if self.input.slots() >= HOP {
            self.input.pop_entire_slice(&mut render)?;
        }
        self.echo.process(&render, mic)
    }
}

struct ReferenceResampler {
    input: Vec<f32>,
    converter: Converter,
    decoded: VecDeque<f32>,
}

impl ReferenceResampler {
    fn new(rate: usize) -> Result<Self> {
        let chunk = rate / 100;
        Ok(Self {
            input: vec![0.0; chunk],
            converter: Converter::new(rate, RATE, chunk)?,
            decoded: VecDeque::with_capacity(HOP * 3),
        })
    }

    fn read(&mut self, input: &mut Consumer<f32>, render: &mut Frame) -> Result<()> {
        while self.decoded.len() < HOP && input.slots() >= self.input.len() {
            input.pop_entire_slice(&mut self.input)?;
            self.decoded.extend(self.converter.run(&self.input)?);
        }
        let ready = self.decoded.len().min(HOP);
        for (destination, sample) in render.iter_mut().zip(self.decoded.drain(..ready)) {
            *destination = sample;
        }
        Ok(())
    }
}

pub(super) fn supports(id: &DeviceId) -> bool {
    #[cfg(target_os = "windows")]
    return id.host() == HostId::Wasapi;
    #[cfg(target_os = "linux")]
    return id.host() == HostId::PulseAudio;
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = id;
        false
    }
}

#[cfg(target_os = "windows")]
fn reference_device(speaker: Device, id: &DeviceId) -> Result<(Device, SupportedStreamConfig)> {
    ensure!(
        id.host() == HostId::Wasapi,
        "Echo cancellation requires a WASAPI playback device"
    );
    // CPAL enables WASAPI loopback when opening a render endpoint for capture.
    let config = speaker.default_output_config()?;
    Ok((speaker, config))
}

#[cfg(target_os = "linux")]
fn reference_device(_: Device, id: &DeviceId) -> Result<(Device, SupportedStreamConfig)> {
    ensure!(
        id.host() == HostId::PulseAudio,
        "Echo cancellation requires a PulseAudio-compatible speaker monitor"
    );
    let monitor = find_device(&virtual_mic::monitor_source(id)?)?;
    let config = monitor.default_input_config()?;
    Ok((monitor, config))
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn reference_device(_: Device, _: &DeviceId) -> Result<(Device, SupportedStreamConfig)> {
    anyhow::bail!("Echo cancellation has no speaker reference on this system")
}

fn reference_capture<T>(
    device: &Device,
    config: StreamConfig,
    output: Producer<f32>,
    errors: SyncSender<()>,
) -> Result<Stream>
where
    T: SizedSample + 'static,
    f32: FromSample<T>,
{
    let mut capture = reference_audio(output, config.channels as usize);
    let stream = device.build_input_stream(
        config,
        move |samples: &[T], _| capture(samples),
        move |error| {
            if !matches!(
                error.kind(),
                ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
            ) {
                let _ = errors.try_send(());
            }
        },
        Some(Duration::from_secs(2)),
    )?;
    stream.play()?;
    Ok(stream)
}

fn reference_audio<T>(mut output: Producer<f32>, channels: usize) -> impl FnMut(&[T]) + Send
where
    T: SizedSample,
    f32: FromSample<T>,
{
    // LocalVQE uses one reference channel. Downmix before buffering and resampling.
    move |samples| {
        let frames = samples.chunks_exact(channels);
        let count = output.slots().min(frames.len());
        if let Ok(mut chunk) = output.write_chunk(count) {
            let (head, tail) = chunk.as_mut_slices();
            for (destination, samples) in head.iter_mut().chain(tail).zip(frames) {
                *destination = samples
                    .iter()
                    .map(|sample| {
                        let sample = sample.to_sample::<f32>();
                        if sample.is_finite() {
                            sample.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        }
                    })
                    .sum::<f32>()
                    / channels as f32;
            }
            chunk.commit_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmix_clamps_input_and_handles_nonfinite_samples() -> Result<()> {
        let (output, mut input) = RingBuffer::new(4);
        let mut capture = reference_audio(output, 2);
        capture(&[2.0_f32, -0.5, f32::NAN, -2.0, 0.75, f32::INFINITY]);
        let mut mixed = [0.0; 3];
        input.pop_entire_slice(&mut mixed)?;
        assert_eq!(mixed, [0.25, -0.5, 0.375]);
        Ok(())
    }

    #[test]
    fn downmix_before_resampling_matches_resampling_both_channels() -> Result<()> {
        for rate in [44_100, 96_000] {
            let chunk = rate / 100;
            let (output, mut input) = RingBuffer::new(4 * chunk);
            let mut capture = reference_audio(output, 2);
            let mut mono = ReferenceResampler::new(rate)?;
            let mut left = Converter::new(rate, RATE, chunk)?;
            let mut right = Converter::new(rate, RATE, chunk)?;
            let mut expected = VecDeque::new();
            for hop in 0..14 {
                if hop != 5 {
                    let samples = |frequency: f32, gain: f32| -> Vec<f32> {
                        (0..chunk)
                            .map(|i| {
                                let t = (hop * chunk + i) as f32 / rate as f32;
                                (std::f32::consts::TAU * frequency * t).sin() * gain
                            })
                            .collect()
                    };
                    let a = samples(317.0, 0.7);
                    let b = samples(2_093.0, 0.3);
                    let stereo: Vec<_> = a.iter().zip(&b).flat_map(|(&a, &b)| [a, b]).collect();
                    capture(&stereo);
                    expected.extend(
                        left.run(&a)?
                            .iter()
                            .zip(right.run(&b)?)
                            .map(|(a, b)| (a + b) * 0.5),
                    );
                }
                let mut render = [0.0; HOP];
                mono.read(&mut input, &mut render)?;
                for actual in render {
                    let expected = expected.pop_front().unwrap_or_default();
                    assert!((actual - expected).abs() < 1e-6);
                }
            }
        }
        Ok(())
    }
}
