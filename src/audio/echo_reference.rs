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
    input: Consumer<[f32; 2]>,
    errors: Receiver<()>,
    input_block: Vec<[f32; 2]>,
    converters: Option<[Converter; 2]>,
    planar: [Vec<f32>; 2],
    decoded: VecDeque<[f32; 2]>,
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
        let chunk = rate / 100;
        let channels = if supported.channels() == 2 { 2 } else { 1 };
        let (producer, input) = RingBuffer::new(rate / 4);
        let (send_error, errors) = mpsc::sync_channel(1);
        let config = stream_config(&monitor, &supported);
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
            input_block: vec![[0.0; 2]; chunk],
            converters: if rate != RATE {
                Some([
                    Converter::new(rate, RATE, chunk)?,
                    Converter::new(rate, RATE, chunk)?,
                ])
            } else {
                None
            },
            planar: [vec![0.0; chunk], vec![0.0; chunk]],
            decoded: VecDeque::with_capacity(HOP * 3),
            echo: EchoCancellation::new(channels),
        })
    }

    fn process(&mut self, mic: &Frame) -> Result<Frame> {
        let chunk = self.input_block.len();
        let available = self.input.slots();
        if available > 6 * chunk {
            self.input.read_chunk(available - 2 * chunk)?.commit_all();
            self.decoded.clear();
        }
        while self.decoded.len() < HOP && self.input.slots() >= chunk {
            self.input.pop_entire_slice(&mut self.input_block)?;
            if let Some([left, right]) = &mut self.converters {
                let [a, b] = &mut self.planar;
                for ((a, b), &[left, right]) in a.iter_mut().zip(b).zip(&self.input_block) {
                    *a = left;
                    *b = right;
                }
                let a = left.run(&self.planar[0])?;
                let b = right.run(&self.planar[1])?;
                self.decoded
                    .extend(a.iter().zip(b).map(|(&left, &right)| [left, right]));
            } else {
                self.decoded.extend(self.input_block.iter().copied());
            }
        }
        // Some loopback drivers stop supplying frames during digital silence.
        let mut render = [[0.0; HOP]; 2];
        let [left, right] = &mut render;
        for ((left, right), [a, b]) in left
            .iter_mut()
            .zip(right)
            .zip(self.decoded.drain(..self.decoded.len().min(HOP)))
        {
            *left = a;
            *right = b;
        }
        self.echo.process(&render, mic)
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
    mut output: Producer<[f32; 2]>,
    errors: SyncSender<()>,
) -> Result<Stream>
where
    T: SizedSample + 'static,
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let stream = device.build_input_stream(
        config,
        move |samples: &[T], _| {
            let frames = samples.chunks_exact(channels);
            let count = output.slots().min(frames.len());
            if let Ok(mut chunk) = output.write_chunk(count) {
                let (head, tail) = chunk.as_mut_slices();
                for (destination, samples) in head.iter_mut().chain(tail).zip(frames) {
                    let convert = |sample: &T| {
                        let sample = sample.to_sample::<f32>();
                        if sample.is_finite() {
                            sample.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        }
                    };
                    *destination = if channels == 2 {
                        [convert(&samples[0]), convert(&samples[1])]
                    } else {
                        let mono = samples.iter().map(convert).sum::<f32>() / channels as f32;
                        [mono; 2]
                    };
                }
                chunk.commit_all();
            }
        },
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
