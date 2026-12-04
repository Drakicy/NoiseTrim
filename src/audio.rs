mod playback_queue;
#[cfg(target_os = "linux")]
mod virtual_mic;
#[cfg(target_os = "windows")]
mod wasapi;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, ensure};
use cpal::{
    Device, DeviceId, ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    SupportedStreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};

use playback_queue::PlaybackQueue;

use crate::{
    dsp::{
        FLOOR_DB, Frame, HOP, Levels, NoiseReductionMode, Params, Pipeline, RATE, db_from_power,
    },
    resample::{Converter, Drift},
};

#[cfg(target_os = "linux")]
use virtual_mic::CaptureWatch;
#[cfg(target_os = "windows")]
use wasapi::CaptureWatch;

/// Provide the Pulse client with a correctly sized local authentication field.
/// A private Unix socket can use peer credentials even on a fresh install
/// where the audio server has never written a cookie file.
#[cfg(target_os = "linux")]
pub fn prepare_pulse_client() -> Result<()> {
    use std::{
        env,
        fs::OpenOptions,
        io::Write,
        os::unix::{fs::OpenOptionsExt, process::CommandExt},
        path::PathBuf,
        process::Command,
    };

    if pulseaudio::socket_path_from_env().is_none() || pulseaudio::cookie_path_from_env().is_some()
    {
        return Ok(());
    }

    let config_cookie = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .map(|config| config.join("pulse/cookie"))
        .filter(|file| file.is_file());
    let cookie = if let Some(file) = config_cookie {
        file
    } else {
        let runtime = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .context("Audio server connection needs a local XDG runtime directory")?;
        let file = runtime.join("noisetrim-pulse-placeholder");
        let mut placeholder = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&file)?;
        placeholder.lock()?;
        let size = placeholder.metadata()?.len();
        if size == 0 {
            placeholder.write_all(&[0; 256])?;
        } else {
            ensure!(size == 256, "Invalid local Pulse client placeholder");
        }
        file
    };

    // Apply the environment to a fresh process before any CPAL or GUI threads
    // exist. The executable re-enters this function with its cookie available.
    Err(Command::new(env::current_exe()?)
        .args(env::args_os().skip(1))
        .env("PULSE_COOKIE", cookie)
        .exec()
        .into())
}

#[derive(Debug, Clone)]
pub struct Endpoint {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Route {
    VirtualMic,
    Hardware(String),
}

#[cfg(target_os = "linux")]
const BUILT_IN_MIC_LABEL: Option<&str> = Some(virtual_mic::LABEL);
#[cfg(not(target_os = "linux"))]
const BUILT_IN_MIC_LABEL: Option<&str> = None;

impl Route {
    pub fn default_route() -> Option<Self> {
        BUILT_IN_MIC_LABEL.map(|_| Self::VirtualMic)
    }

    pub fn label(&self, outputs: &[Endpoint]) -> String {
        match self {
            Self::VirtualMic => BUILT_IN_MIC_LABEL
                .unwrap_or("Unavailable virtual microphone")
                .to_owned(),
            Self::Hardware(id) => outputs.iter().find(|point| point.id == *id).map_or_else(
                || "Unavailable output".to_owned(),
                |point| point.name.clone(),
            ),
        }
    }
}

#[derive(Default)]
pub struct Devices {
    pub inputs: Vec<Endpoint>,
    pub outputs: Vec<Endpoint>,
    pub listeners: Vec<Endpoint>,
    pub default_input: Option<String>,
}

impl Devices {
    pub fn query() -> Self {
        let host = cpal::default_host();
        let mut inputs = Vec::new();
        let mut listeners = Vec::new();
        for device in host.input_devices().into_iter().flatten() {
            let Ok(id) = device.id() else { continue };
            let input = selectable(&id, true);
            let listener = selectable_listener(&id);
            if input || listener {
                let endpoint = Endpoint {
                    id: id.to_string(),
                    name: device.to_string(),
                };
                if listener {
                    listeners.push(endpoint.clone());
                }
                if input {
                    inputs.push(endpoint);
                }
            }
        }
        let outputs = host
            .output_devices()
            .into_iter()
            .flatten()
            .filter_map(|device| {
                let id = device.id().ok()?;
                selectable(&id, false).then(|| Endpoint {
                    id: id.to_string(),
                    name: device.to_string(),
                })
            })
            .collect();
        let default_input = host
            .default_input_device()
            .and_then(|device| {
                let id = device.id().ok()?;
                selectable(&id, true).then_some(id)
            })
            .map(|id| id.to_string())
            .filter(|id| inputs.iter().any(|endpoint| endpoint.id == *id))
            .or_else(|| inputs.first().map(|endpoint| endpoint.id.clone()));
        Self {
            inputs,
            outputs,
            listeners,
            default_input,
        }
    }
}

fn selectable_listener(id: &DeviceId) -> bool {
    let _ = id;
    #[cfg(target_os = "linux")]
    {
        id.host() == cpal::HostId::PulseAudio
            && !matches!(id.id(), virtual_mic::SOURCE | virtual_mic::SINK_MONITOR)
    }
    #[cfg(target_os = "windows")]
    {
        id.host() == cpal::HostId::Wasapi
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        false
    }
}

fn selectable(id: &DeviceId, input: bool) -> bool {
    #[cfg(target_os = "linux")]
    if id.host() == cpal::HostId::PulseAudio {
        return !matches!(id.id(), virtual_mic::SOURCE | virtual_mic::SINK)
            && !(input && id.id().ends_with(".monitor"));
    } else if id.host() == cpal::HostId::Alsa {
        return id.id() != "null";
    }
    let _ = (id, input);
    true
}

fn device(id: &str, input: bool) -> Result<Device> {
    let id: DeviceId = id.parse()?;
    let device = find_device(&id)?;
    ensure!(
        selectable(&id, input),
        "Choose a physical microphone or a selectable output"
    );
    Ok(device)
}

fn find_device(id: &DeviceId) -> Result<Device> {
    let host = cpal::host_from_id(id.host())?;
    host.device_by_id(id)
        .ok_or_else(|| cpal::Error::from(ErrorKind::DeviceNotAvailable))
        .with_context(|| format!("Audio device is unavailable ({id})"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Starting,
    Reconnecting,
    WaitingForListener,
    Running,
    Stopping,
    Failed,
}

struct Controls {
    input_gain_db: AtomicI32,
    flags: AtomicU32,
    cutoff: AtomicU32,
    attenuation: AtomicI32,
    threshold: AtomicU32,
    close_frames: AtomicU32,
    output_gain_db: AtomicI32,
}

impl Controls {
    fn new(params: Params) -> Self {
        let controls = Self {
            input_gain_db: AtomicI32::new(0),
            flags: AtomicU32::new(0),
            cutoff: AtomicU32::new(0),
            attenuation: AtomicI32::new(0),
            threshold: AtomicU32::new(0),
            close_frames: AtomicU32::new(0),
            output_gain_db: AtomicI32::new(0),
        };
        controls.store(params);
        controls
    }

    fn store(&self, params: Params) {
        self.input_gain_db.store(params.input_gain_db, Relaxed);
        self.flags.store(
            u32::from(params.high_pass)
                | (u32::from(params.denoise) << 1)
                | (u32::from(params.gate) << 2)
                | (u32::from(params.noise_mode == NoiseReductionMode::Performance) << 3),
            Relaxed,
        );
        self.cutoff.store(params.cutoff.to_bits(), Relaxed);
        self.attenuation.store(params.attenuation, Relaxed);
        self.threshold.store(params.threshold.to_bits(), Relaxed);
        self.close_frames.store(params.close_frames, Relaxed);
        self.output_gain_db.store(params.output_gain_db, Relaxed);
    }

    fn load(&self) -> Params {
        let flags = self.flags.load(Relaxed);
        Params {
            input_gain_db: self.input_gain_db.load(Relaxed),
            high_pass: flags & 1 != 0,
            denoise: flags & 2 != 0,
            noise_mode: if flags & 8 == 0 {
                NoiseReductionMode::Quality
            } else {
                NoiseReductionMode::Performance
            },
            gate: flags & 4 != 0,
            cutoff: f32::from_bits(self.cutoff.load(Relaxed)),
            attenuation: self.attenuation.load(Relaxed),
            threshold: f32::from_bits(self.threshold.load(Relaxed)),
            close_frames: self.close_frames.load(Relaxed),
            output_gain_db: self.output_gain_db.load(Relaxed),
        }
    }
}

struct Meters {
    enabled: AtomicBool,
    output: AtomicU32,
    underruns: AtomicU32,
    input_dropped: AtomicU32,
    output_dropped: AtomicU32,
    playback_target: AtomicU32,
    capture_quantum: AtomicU32,
    playback_frames: AtomicU32,
    capture_frames: AtomicU32,
}

impl Meters {
    fn new() -> Self {
        Self {
            enabled: AtomicBool::new(true),
            output: AtomicU32::new(FLOOR_DB.to_bits()),
            underruns: AtomicU32::new(0),
            input_dropped: AtomicU32::new(0),
            output_dropped: AtomicU32::new(0),
            playback_target: AtomicU32::new(0),
            capture_quantum: AtomicU32::new(0),
            playback_frames: AtomicU32::new(0),
            capture_frames: AtomicU32::new(0),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Dropouts {
    pub underruns: u32,
    pub input_samples: u32,
    pub output_samples: u32,
}

pub struct Session {
    worker: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    controls: Arc<Controls>,
    meters: Arc<Meters>,
    messages: Receiver<Message>,
    pub levels: Consumer<Levels>,
    pub state: State,
    pub error: Option<String>,
}

enum Listener {
    Device(String),
    VirtualMic,
}

impl Session {
    pub fn start(
        input: String,
        route: Route,
        params: Params,
        wake_ui: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        Self::start_with_listener(input, route, None, params, wake_ui)
    }

    pub fn start_with_listener(
        input: String,
        route: Route,
        listener: Option<String>,
        params: Params,
        wake_ui: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        if let Some(listener) = &listener {
            ensure!(
                *listener != input,
                "Choose a listener device different from the microphone"
            );
            ensure!(
                matches!(route, Route::Hardware(_)),
                "Choose a playback device for this listener"
            );
        }
        Self::launch(
            input,
            Some(route),
            listener.map(Listener::Device),
            params,
            wake_ui,
        )
    }

    pub fn start_virtual_mic_with_listener(
        input: String,
        params: Params,
        wake_ui: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        Self::launch(
            input,
            Some(Route::VirtualMic),
            Some(Listener::VirtualMic),
            params,
            wake_ui,
        )
    }

    pub fn start_listening(
        input: String,
        params: Params,
        wake_ui: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        Self::launch(input, None, None, params, wake_ui)
    }

    fn launch(
        input: String,
        route: Option<Route>,
        listener: Option<Listener>,
        params: Params,
        wake_ui: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let controls = Arc::new(Controls::new(params));
        let meters = Arc::new(Meters::new());
        let (notify, messages) = mpsc::channel();
        let (telemetry, levels) = RingBuffer::new(120);
        let worker = Worker {
            stop: stop.clone(),
            controls: controls.clone(),
            meters: meters.clone(),
            notify,
            telemetry,
            wake_ui: Box::new(wake_ui),
            state: State::Starting,
        };
        let worker = thread::Builder::new()
            .name("noisetrim-audio".into())
            .spawn(move || {
                let mut worker = worker;
                if let Err(error) = worker.run(&input, route, listener.as_ref()) {
                    worker.report(Message::Failure(format!("{error:#}")));
                } else {
                    (worker.wake_ui)();
                }
            })
            .context("Start audio worker")?;
        Ok(Self {
            worker: Some(worker),
            stop,
            controls,
            meters,
            messages,
            levels,
            state: State::Starting,
            error: None,
        })
    }

    pub fn update(&mut self, params: Params) {
        self.controls.store(params);
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
            && let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            self.state = State::Failed;
            self.error = Some("The audio worker stopped unexpectedly".into());
        }
        for message in self.messages.try_iter() {
            match message {
                Message::State(state) if !self.stop.load(Relaxed) => self.state = state,
                Message::State(_) => {}
                Message::Failure(error) if !self.stop.load(Relaxed) => {
                    self.state = State::Failed;
                    self.error = Some(error);
                }
                Message::Failure(_) => {}
            }
        }
    }

    pub fn is_finished(&self) -> bool {
        self.worker.is_none()
    }

    pub fn output_db(&self) -> f32 {
        f32::from_bits(self.meters.output.load(Relaxed))
    }

    pub fn set_metering(&self, enabled: bool) {
        if self.meters.enabled.swap(enabled, Relaxed) && !enabled {
            self.meters.output.store(FLOOR_DB.to_bits(), Relaxed);
        }
    }

    pub fn dropouts(&self) -> Dropouts {
        Dropouts {
            underruns: self.meters.underruns.load(Relaxed),
            input_samples: self.meters.input_dropped.load(Relaxed),
            output_samples: self.meters.output_dropped.load(Relaxed),
        }
    }

    pub fn stop(&mut self) {
        self.state = State::Stopping;
        self.stop.store(true, Relaxed);
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

enum Message {
    State(State),
    Failure(String),
}

struct Worker {
    stop: Arc<AtomicBool>,
    controls: Arc<Controls>,
    meters: Arc<Meters>,
    notify: mpsc::Sender<Message>,
    telemetry: Producer<Levels>,
    wake_ui: Box<dyn Fn() + Send>,
    state: State,
}

const FIRST_RETRY: Duration = Duration::from_millis(250);
const MAX_RETRY: Duration = Duration::from_secs(4);

struct ListenerSignal {
    pending: AtomicBool,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    worker: thread::Thread,
}

impl ListenerSignal {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            pending: AtomicBool::new(false),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            worker: thread::current(),
        })
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    fn notify(&self) {
        self.pending.store(true, Relaxed);
        self.worker.unpark();
    }

    fn take(&self) -> bool {
        self.pending.swap(false, Relaxed)
    }
}

impl Worker {
    fn report(&self, message: Message) {
        let _ = self.notify.send(message);
        (self.wake_ui)();
    }

    fn set_state(&mut self, state: State) {
        if self.state != state {
            self.state = state;
            self.report(Message::State(state));
        }
    }

    fn wait_to_reconnect(&mut self, error: anyhow::Error, delay: &mut Duration) -> Result<()> {
        if !can_reconnect(&error) {
            return Err(error);
        }
        self.meters.output.store(FLOOR_DB.to_bits(), Relaxed);
        self.set_state(State::Reconnecting);
        let retry_at = Instant::now() + *delay;
        // A callback from a closing stream may have left an unpark token.
        while !self.stop.load(Relaxed)
            && let Some(remaining) = retry_at.checked_duration_since(Instant::now())
        {
            thread::park_timeout(remaining);
        }
        *delay = (*delay * 2).min(MAX_RETRY);
        Ok(())
    }

    fn run(
        &mut self,
        input: &str,
        route: Option<Route>,
        listener: Option<&Listener>,
    ) -> Result<()> {
        // Keep a clean initial state for each period of capture.
        let mut template = Pipeline::new(self.controls.load())?;
        let listener_signal = ListenerSignal::new();
        let mut retry_delay = FIRST_RETRY;
        while !self.stop.load(Relaxed) {
            let result = Routing::open(route.as_ref(), listener, &listener_signal).and_then(
                |mut routing| {
                    self.run_route(
                        input,
                        &mut routing,
                        &mut template,
                        &listener_signal,
                        &mut retry_delay,
                    )
                },
            );
            if let Err(error) = result {
                self.wait_to_reconnect(error, &mut retry_delay)?;
            }
        }
        Ok(())
    }

    fn run_route(
        &mut self,
        input: &str,
        routing: &mut Routing,
        template: &mut Pipeline,
        listener_signal: &ListenerSignal,
        retry_delay: &mut Duration,
    ) -> Result<()> {
        let mut active = None;
        let mut check_at = Instant::now();

        while !self.stop.load(Relaxed) {
            let params = self.controls.load();
            if template.noise_mode() != params.noise_mode {
                active = None;
                self.meters.output.store(FLOOR_DB.to_bits(), Relaxed);
                self.set_state(State::Starting);
                *template = Pipeline::new(params)?;
                check_at = Instant::now();
            }
            let now = Instant::now();
            if listener_signal.take() || now >= check_at {
                let (demand, interval) = routing.demand()?;
                let next_state = if demand {
                    if active.is_none() {
                        routing.check_endpoint()?;
                        match self.open_streams(input, routing, template, params.gate) {
                            Ok(streams) => active = Some(streams),
                            Err(error) => {
                                self.wait_to_reconnect(error, retry_delay)?;
                                check_at = Instant::now();
                                continue;
                            }
                        }
                    }
                    State::Running
                } else {
                    if active.take().is_some() {
                        self.meters.output.store(FLOOR_DB.to_bits(), Relaxed);
                    }
                    *retry_delay = FIRST_RETRY;
                    State::WaitingForListener
                };
                self.set_state(next_state);
                check_at = now + interval;
            }

            if let Some(streams) = &mut active {
                if streams.capture.pipeline.needs_gate_buffer(params.gate) {
                    // Reopen the streams to prime lookahead before applying the gate.
                    active = None;
                    check_at = Instant::now();
                    continue;
                }
                let processed = streams.check(&self.meters, now).and_then(|()| {
                    streams
                        .capture
                        .tick(params, &self.meters, &mut self.telemetry, |audio| {
                            streams.output.write(audio)
                        })
                });
                match processed {
                    Ok(true) => {
                        *retry_delay = FIRST_RETRY;
                        continue;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        active = None;
                        self.wait_to_reconnect(error, retry_delay)?;
                        check_at = Instant::now();
                        continue;
                    }
                }
            }

            let until_check = check_at.saturating_duration_since(Instant::now());
            thread::park_timeout(if active.is_some() {
                until_check.min(Duration::from_millis(20))
            } else {
                until_check
            });
        }
        Ok(())
    }

    fn open_streams(
        &self,
        input: &str,
        routing: &Routing,
        template: &Pipeline,
        gate_enabled: bool,
    ) -> Result<Streams> {
        let input = device(input, true).context("Find the selected microphone")?;
        let destination = routing.destination()?;
        #[cfg(target_os = "linux")]
        let pulse = virtual_mic::StreamDevices::new(&input.id()?, &destination.id()?)?;
        let output = Output::open(destination, self.meters.clone())?;
        let capture = Active::new(
            input,
            template.for_capture(gate_enabled),
            self.meters.clone(),
        )?;
        Ok(Streams {
            capture,
            output,
            capture_activity: StreamActivity::new(self.meters.capture_frames.load(Relaxed)),
            playback_activity: StreamActivity::new(self.meters.playback_frames.load(Relaxed)),
            #[cfg(target_os = "linux")]
            pulse,
        })
    }
}

fn can_reconnect(error: &anyhow::Error) -> bool {
    if let Some(error) = error.downcast_ref::<cpal::Error>() {
        return matches!(
            error.kind(),
            ErrorKind::DeviceNotAvailable
                | ErrorKind::DeviceBusy
                | ErrorKind::HostUnavailable
                | ErrorKind::StreamInvalidated
        );
    }
    #[cfg(target_os = "linux")]
    {
        virtual_mic::can_reconnect(error)
    }
    #[cfg(target_os = "windows")]
    {
        wasapi::can_reconnect(error)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    false
}

struct Streams {
    capture: Active,
    output: Output,
    capture_activity: StreamActivity,
    playback_activity: StreamActivity,
    #[cfg(target_os = "linux")]
    pulse: Option<virtual_mic::StreamDevices>,
}

impl Streams {
    fn check(&mut self, meters: &Meters, now: Instant) -> Result<()> {
        self.output.check()?;
        #[cfg(target_os = "linux")]
        if let Some(devices) = &mut self.pulse {
            devices.check(now)?;
        }
        self.capture_activity
            .check(meters.capture_frames.load(Relaxed), now)
            .context("Microphone stream stopped delivering audio")?;
        self.playback_activity
            .check(meters.playback_frames.load(Relaxed), now)
            .context("Output stream stopped requesting audio")
    }
}

struct StreamActivity {
    frames: u32,
    last_progress: Instant,
}

impl StreamActivity {
    fn new(frames: u32) -> Self {
        Self {
            frames,
            last_progress: Instant::now(),
        }
    }

    fn check(&mut self, frames: u32, now: Instant) -> Result<()> {
        if frames != self.frames {
            self.frames = frames;
            self.last_progress = now;
        } else if now.saturating_duration_since(self.last_progress) >= Duration::from_secs(3) {
            // Some drivers stop calling back after suspend without reporting an error.
            return Err(cpal::Error::from(ErrorKind::StreamInvalidated).into());
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn loss_of_callbacks_requires_reconnecting() -> Result<()> {
    let mut activity = StreamActivity::new(0);
    let start = activity.last_progress;
    activity.check(480, start + Duration::from_secs(2))?;
    activity.check(480, start + Duration::from_secs(4))?;
    let error = activity
        .check(480, start + Duration::from_secs(5))
        .unwrap_err();
    assert!(can_reconnect(&error));
    Ok(())
}

enum Routing {
    Hardware(String),
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    WatchedOutput(String, CaptureWatch),
    #[cfg(target_os = "linux")]
    Virtual(virtual_mic::VirtualMic, bool),
    DefaultOutput,
}

impl Routing {
    fn open(
        route: Option<&Route>,
        listener: Option<&Listener>,
        signal: &Arc<ListenerSignal>,
    ) -> Result<Self> {
        let _ = (listener, signal);
        match route {
            Some(Route::Hardware(id)) => {
                #[cfg(any(target_os = "linux", target_os = "windows"))]
                if let Some(Listener::Device(listener)) = listener {
                    let watch = CaptureWatch::for_input(listener, signal)
                        .context("Open listener device")?;
                    return Ok(Self::WatchedOutput(id.clone(), watch));
                }
                Ok(Self::Hardware(id.clone()))
            }
            #[cfg(target_os = "linux")]
            Some(Route::VirtualMic) => {
                let mut endpoint = virtual_mic::VirtualMic::new()?;
                let watched = matches!(listener, Some(Listener::VirtualMic));
                if watched {
                    endpoint.watch_listener(signal);
                }
                Ok(Self::Virtual(endpoint, watched))
            }
            #[cfg(not(target_os = "linux"))]
            Some(Route::VirtualMic) => anyhow::bail!("Choose a playback device for your output"),
            None => Ok(Self::DefaultOutput),
        }
    }

    fn demand(&mut self) -> Result<(bool, Duration)> {
        Ok(match self {
            Self::Hardware(_) | Self::DefaultOutput => (true, Duration::from_secs(60)),
            #[cfg(target_os = "linux")]
            Self::Virtual(_, false) => (true, Duration::from_secs(60)),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            Self::WatchedOutput(_, watch) => (
                watch.is_listened_to().context("Check listener device")?,
                watch.poll_interval(),
            ),
            #[cfg(target_os = "linux")]
            Self::Virtual(endpoint, true) => (
                endpoint
                    .is_listened_to()
                    .context("Check who is recording the virtual mic")?,
                endpoint.poll_interval(),
            ),
        })
    }

    fn destination(&self) -> Result<Device> {
        match self {
            Self::Hardware(id) => device(id, false),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            Self::WatchedOutput(id, _) => device(id, false),
            #[cfg(target_os = "linux")]
            Self::Virtual(endpoint, _) => find_device(&endpoint.sink_id()),
            Self::DefaultOutput => {
                let output = cpal::default_host()
                    .default_output_device()
                    .ok_or_else(|| cpal::Error::from(ErrorKind::DeviceNotAvailable))
                    .context("No default playback device")?;
                let id = output.id()?;
                ensure!(selectable(&id, false), "Choose a system playback device");
                Ok(output)
            }
        }
    }

    fn check_endpoint(&mut self) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Self::Virtual(endpoint, _) = self {
            endpoint.check()?;
        }
        Ok(())
    }
}

struct Output {
    _stream: Stream,
    queue: Producer<f32>,
    converter: Converter,
    rate: usize,
    drift: Drift,
    meters: Arc<Meters>,
    errors: Receiver<anyhow::Error>,
}

impl Output {
    fn open(device: Device, meters: Arc<Meters>) -> Result<Self> {
        let (error_tx, errors) = mpsc::sync_channel(2);
        let config = device
            .default_output_config()
            .context("Read output format")?;
        let rate = config.sample_rate() as usize;
        ensure!(rate >= 8_000, "Unsupported audio sample rate");
        meters
            .playback_target
            .store(PlaybackQueue::initial_target(rate) as u32, Relaxed);
        let (queue, receiver) = RingBuffer::new(rate / 4);
        let stream = open_playback(
            &device,
            stream_config(&device, &config),
            config.sample_format(),
            receiver,
            meters.clone(),
            error_tx,
        )
        .context("Open output")?;
        stream.play().context("Start output")?;
        Ok(Self {
            _stream: stream,
            queue,
            converter: Converter::new(RATE, rate, HOP)?,
            rate,
            drift: Drift::new(),
            meters,
            errors,
        })
    }

    fn check(&self) -> Result<()> {
        if let Ok(error) = self.errors.try_recv() {
            return Err(error);
        }
        Ok(())
    }

    fn write(&mut self, audio: &Frame) -> Result<()> {
        let target = self.meters.playback_target.load(Relaxed) as usize;
        let queued = self.queue.buffer().capacity() - self.queue.slots();
        let trim = self.drift.trim(queued, target, self.rate);
        self.converter.trim(trim)?;
        let audio = self.converter.run(audio)?;
        let dropped = self.queue.push_partial_slice(audio).1.len();
        self.meters
            .output_dropped
            .fetch_add(dropped as u32, Relaxed);
        Ok(())
    }
}

struct Active {
    _capture: Stream,
    input: Consumer<f32>,
    errors: Receiver<anyhow::Error>,
    pipeline: Pipeline,
    input_converter: Option<Converter>,
    input_buffer: Vec<f32>,
    frame: Frame,
    fill: usize,
    input_rate: usize,
    hop_count: usize,
}

impl Active {
    fn new(input: Device, pipeline: Pipeline, meters: Arc<Meters>) -> Result<Self> {
        let input_config = input
            .default_input_config()
            .context("Read microphone format")?;
        let input_rate = input_config.sample_rate() as usize;
        ensure!(input_rate >= 8_000, "Unsupported audio sample rate");
        let (capture_tx, capture_rx) = RingBuffer::new(input_rate / 4);
        let (error_tx, errors) = mpsc::sync_channel(2);
        let input_chunk = input_rate / 100;
        let input_converter = if input_rate == RATE {
            None
        } else {
            Some(Converter::new(input_rate, RATE, input_chunk)?)
        };
        meters.capture_quantum.store(0, Relaxed);

        let capture = open_capture(
            &input,
            stream_config(&input, &input_config),
            input_config.sample_format(),
            capture_tx,
            meters,
            error_tx,
        )
        .context("Open microphone")?;
        capture.play().context("Start microphone")?;

        Ok(Self {
            _capture: capture,
            input: capture_rx,
            errors,
            pipeline,
            input_converter,
            input_buffer: vec![0.0; input_chunk],
            frame: [0.0; HOP],
            fill: 0,
            input_rate,
            hop_count: 0,
        })
    }

    fn tick(
        &mut self,
        params: Params,
        meters: &Meters,
        telemetry: &mut Producer<Levels>,
        mut send: impl FnMut(&Frame) -> Result<()>,
    ) -> Result<bool> {
        if let Ok(error) = self.errors.try_recv() {
            return Err(error);
        }

        let backlog = self.input.slots();
        let quantum = meters.capture_quantum.load(Relaxed) as usize;
        let max_backlog = (self.input_rate * 60 / 1_000).max(quantum + 2 * self.input_buffer.len());
        let excess = backlog.saturating_sub(max_backlog);
        if excess > 0 {
            self.input.read_chunk(excess)?.commit_all();
            meters.input_dropped.fetch_add(excess as u32, Relaxed);
        }
        if self.input.slots() < self.input_buffer.len() {
            return Ok(false);
        }

        self.input.pop_entire_slice(&mut self.input_buffer)?;
        let mut samples = if let Some(converter) = &mut self.input_converter {
            converter.run(&self.input_buffer)?
        } else {
            self.input_buffer.as_slice()
        };

        while !samples.is_empty() {
            let take = (HOP - self.fill).min(samples.len());
            self.frame[self.fill..self.fill + take].copy_from_slice(&samples[..take]);
            self.fill += take;
            samples = &samples[take..];
            if self.fill == HOP {
                self.hop_count = (self.hop_count + 1) % 5;
                let measure = self.hop_count == 0 && meters.enabled.load(Relaxed);
                let (audio, levels) = self.pipeline.process_frame(&self.frame, params, measure)?;
                self.fill = 0;
                send(&audio)?;
                if measure {
                    let _ = telemetry.push(levels);
                }
            }
        }
        Ok(true)
    }
}

fn stream_config(device: &Device, supported: &SupportedStreamConfig) -> StreamConfig {
    let config = supported.config();
    #[cfg(target_os = "linux")]
    if device
        .id()
        .is_ok_and(|id| id.host() == cpal::HostId::PulseAudio)
    {
        return StreamConfig {
            buffer_size: cpal::BufferSize::Fixed(config.sample_rate / 100),
            ..config
        };
    }
    let _ = device;
    config
}

macro_rules! pcm_format {
    ($format:expr, $function:ident, $($arg:expr),+ $(,)?) => {
        match $format {
            SampleFormat::F32 => $function::<f32>($($arg),+),
            SampleFormat::F64 => $function::<f64>($($arg),+),
            SampleFormat::I8 => $function::<i8>($($arg),+),
            SampleFormat::I16 => $function::<i16>($($arg),+),
            SampleFormat::I24 => $function::<cpal::I24>($($arg),+),
            SampleFormat::I32 => $function::<i32>($($arg),+),
            SampleFormat::I64 => $function::<i64>($($arg),+),
            SampleFormat::U8 => $function::<u8>($($arg),+),
            SampleFormat::U16 => $function::<u16>($($arg),+),
            SampleFormat::U24 => $function::<cpal::U24>($($arg),+),
            SampleFormat::U32 => $function::<u32>($($arg),+),
            SampleFormat::U64 => $function::<u64>($($arg),+),
            unsupported => Err(anyhow!("Unsupported PCM format {unsupported}")),
        }
    };
}

fn open_capture(
    device: &Device,
    config: StreamConfig,
    format: SampleFormat,
    output: Producer<f32>,
    meters: Arc<Meters>,
    errors: SyncSender<anyhow::Error>,
) -> Result<Stream> {
    pcm_format!(format, capture, device, config, output, meters, errors)
}

fn open_playback(
    device: &Device,
    config: StreamConfig,
    format: SampleFormat,
    input: Consumer<f32>,
    meters: Arc<Meters>,
    errors: SyncSender<anyhow::Error>,
) -> Result<Stream> {
    pcm_format!(format, playback, device, config, input, meters, errors)
}

fn report_error(
    error: cpal::Error,
    name: &'static str,
    meters: &Meters,
    errors: &SyncSender<anyhow::Error>,
) {
    match error.kind() {
        cpal::ErrorKind::Xrun => {
            meters.underruns.fetch_add(1, Relaxed);
        }
        ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {}
        _ => {
            let _ = errors.try_send(anyhow::Error::new(error).context(name));
        }
    }
}

fn capture<T>(
    device: &Device,
    config: StreamConfig,
    mut output: Producer<f32>,
    meters: Arc<Meters>,
    errors: SyncSender<anyhow::Error>,
) -> Result<Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let error_meters = meters.clone();
    let worker = thread::current();
    Ok(device.build_input_stream(
        config,
        move |data: &[T], _| {
            let frames = data.len() / channels;
            meters.capture_frames.fetch_add(frames as u32, Relaxed);
            let take = output.slots().min(frames);
            meters.capture_quantum.fetch_max(frames as u32, Relaxed);
            if let Ok(mut chunk) = output.write_chunk(take) {
                let (first, second) = chunk.as_mut_slices();
                for (destination, frame) in first
                    .iter_mut()
                    .chain(second)
                    .zip(data.chunks_exact(channels))
                {
                    let sum: f64 = frame
                        .iter()
                        .map(|s| s.to_sample::<f32>())
                        .filter(|s| s.is_finite())
                        .map(f64::from)
                        .sum();
                    *destination = (sum / channels as f64).clamp(-1.0, 1.0) as f32;
                }
                chunk.commit_all();
                worker.unpark();
            }
            if frames > take {
                meters
                    .input_dropped
                    .fetch_add((frames - take) as u32, Relaxed);
            }
        },
        move |error| report_error(error, "Microphone", &error_meters, &errors),
        Some(Duration::from_secs(2)),
    )?)
}

fn playback<T>(
    device: &Device,
    config: StreamConfig,
    mut input: Consumer<f32>,
    meters: Arc<Meters>,
    errors: SyncSender<anyhow::Error>,
) -> Result<Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let rate = config.sample_rate as usize;
    let error_meters = meters.clone();
    let mut primed = false;
    let mut buffer = PlaybackQueue::new(rate, Instant::now());
    Ok(device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            data.fill(T::EQUILIBRIUM);
            let frames = data.len() / channels;
            meters.playback_frames.fetch_add(frames as u32, Relaxed);
            let now = Instant::now();
            let available = input.slots();
            let target = buffer.observe(frames, now);
            meters.playback_target.store(target as u32, Relaxed);
            if !primed {
                primed = available >= target;
            }
            let measure = meters.enabled.load(Relaxed);
            let mut power = 0.0;
            if primed {
                let surplus = available.saturating_sub(target + rate * 45 / 1_000);
                if surplus > 0
                    && let Ok(old) = input.read_chunk(surplus)
                {
                    old.commit_all();
                    meters.output_dropped.fetch_add(surplus as u32, Relaxed);
                }
                let take = (available - surplus).min(frames);
                if let Ok(chunk) = input.read_chunk(take) {
                    let (first, second) = chunk.as_slices();
                    for (frame, &sample) in data
                        .chunks_exact_mut(channels)
                        .zip(first.iter().chain(second))
                    {
                        let sample = sample.clamp(-1.0, 1.0);
                        if measure {
                            power += sample * sample;
                        }
                        frame.fill(T::from_sample(sample));
                    }
                    chunk.commit_all();
                }
                if take < frames {
                    primed = false;
                    meters.underruns.fetch_add(1, Relaxed);
                    meters
                        .playback_target
                        .store(buffer.underrun(now) as u32, Relaxed);
                }
            }
            if measure {
                meters.output.store(
                    db_from_power(power / frames.max(1) as f32).to_bits(),
                    Relaxed,
                );
            }
        },
        move |error| report_error(error, "Output", &error_meters, &errors),
        Some(Duration::from_secs(2)),
    )?)
}
