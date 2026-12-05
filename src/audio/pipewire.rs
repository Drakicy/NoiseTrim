use std::{
    env,
    ffi::{CString, c_char, c_int, c_void},
    path::PathBuf,
    ptr::{self, NonNull},
    rc::Rc,
    slice,
    sync::{
        Arc,
        atomic::{AtomicI32, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use cpal::{DeviceId, ErrorKind, HostId};

use super::ListenerSignal;

const PAUSED: i32 = 2;
const STREAMING: i32 = 3;

type Process = unsafe extern "C" fn(*mut c_void, *mut f32, usize);
type State = unsafe extern "C" fn(*mut c_void, c_int);

unsafe extern "C" {
    fn noisetrim_pw_host_new() -> *mut c_void;
    fn noisetrim_pw_host_drop(host: *mut c_void);
    fn noisetrim_pw_stream_new(
        host: *mut c_void,
        target: *const c_char,
        state: State,
        state_data: *mut c_void,
        callback: Option<Process>,
        process_data: *mut c_void,
    ) -> *mut c_void;
    fn noisetrim_pw_stream_drop(stream: *mut c_void);
    fn noisetrim_pw_set_process(
        stream: *mut c_void,
        callback: Option<Process>,
        process_data: *mut c_void,
    );
}

struct Host(NonNull<c_void>);

impl Drop for Host {
    fn drop(&mut self) {
        unsafe { noisetrim_pw_host_drop(self.0.as_ptr()) };
    }
}

struct Status {
    state: AtomicI32,
    wake: Arc<ListenerSignal>,
}

unsafe extern "C" fn status(data: *mut c_void, state: c_int) {
    // The stream owns the status box until PipeWire has stopped dispatching callbacks.
    let status = unsafe { &*data.cast::<Status>() };
    status.state.store(state, Relaxed);
    status.wake.notify();
}

type CaptureCallback = Box<dyn FnMut(&[f32]) + Send>;
type PlaybackCallback = Box<dyn FnMut(&mut [f32]) + Send>;

unsafe extern "C" fn capture(data: *mut c_void, audio: *mut f32, frames: usize) {
    // The C bridge validates the buffer bounds and only lends it for this callback.
    let callback = unsafe { &mut *data.cast::<CaptureCallback>() };
    callback(unsafe { slice::from_raw_parts(audio, frames) });
}

unsafe extern "C" fn playback(data: *mut c_void, audio: *mut f32, frames: usize) {
    let callback = unsafe { &mut *data.cast::<PlaybackCallback>() };
    callback(unsafe { slice::from_raw_parts_mut(audio, frames) });
}

struct Stream {
    handle: NonNull<c_void>,
    host: Rc<Host>,
    status: Box<Status>,
}

impl Stream {
    fn open(
        host: Rc<Host>,
        target: Option<&CString>,
        wake: Arc<ListenerSignal>,
        callback: Option<Process>,
        data: *mut c_void,
    ) -> Result<Self> {
        let mut status_data = Box::new(Status {
            state: AtomicI32::new(0),
            wake,
        });
        let handle = unsafe {
            noisetrim_pw_stream_new(
                host.0.as_ptr(),
                target.map_or(ptr::null(), |name| name.as_ptr()),
                status,
                ptr::from_mut(status_data.as_mut()).cast(),
                callback,
                data,
            )
        };
        let handle = NonNull::new(handle).context("Create native PipeWire stream")?;
        Ok(Self {
            handle,
            host,
            status: status_data,
        })
    }

    fn set_process(&self, callback: Option<Process>, data: *mut c_void) {
        // The native callback lock guards removal and waits for any in-flight call.
        unsafe { noisetrim_pw_set_process(self.handle.as_ptr(), callback, data) };
    }

    fn state(&self) -> i32 {
        self.status.state.load(Relaxed)
    }

    fn check(&self) -> Result<()> {
        if self.state() <= 0 {
            return Err(cpal::Error::from(ErrorKind::StreamInvalidated).into());
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { noisetrim_pw_stream_drop(self.handle.as_ptr()) };
    }
}

pub(super) struct Source(Stream);

impl Source {
    pub(super) fn try_open(input: &str, wake: Arc<ListenerSignal>) -> Result<Option<Rc<Self>>> {
        let id: DeviceId = input.parse()?;
        if id.host() != HostId::PulseAudio || env::var_os("NOISETRIM_PULSE_AUDIO").is_some() {
            return Ok(None);
        }
        let socket = env::var_os("PIPEWIRE_RUNTIME_DIR")
            .or_else(|| env::var_os("XDG_RUNTIME_DIR"))
            .map(PathBuf::from)
            .map(|dir| dir.join("pipewire-0"));
        if env::var_os("PIPEWIRE_REMOTE").is_none() && !socket.is_some_and(|path| path.exists()) {
            return Ok(None);
        }

        let host = NonNull::new(unsafe { noisetrim_pw_host_new() })
            .map(Host)
            .context("Load system PipeWire")?;
        let source = Stream::open(Rc::new(host), None, wake, None, ptr::null_mut())?;
        let deadline = Instant::now() + Duration::from_secs(1);
        while source.state() < PAUSED {
            ensure!(
                source.state() >= 0,
                "PipeWire rejected the virtual microphone"
            );
            ensure!(
                Instant::now() < deadline,
                "PipeWire did not register the virtual microphone"
            );
            thread::park_timeout(Duration::from_millis(20));
        }
        Ok(Some(Rc::new(Self(source))))
    }

    pub(super) fn is_streaming(&self) -> bool {
        self.0.state() == STREAMING
    }

    pub(super) fn check(&self) -> Result<()> {
        self.0.check()
    }

    pub(super) fn capture(
        &self,
        id: &DeviceId,
        callback: impl FnMut(&[f32]) + Send + 'static,
    ) -> Result<Capture> {
        let target = CString::new(id.id())?;
        let mut data = Box::new(Box::new(callback) as CaptureCallback);
        let stream = Stream::open(
            Rc::clone(&self.0.host),
            Some(&target),
            Arc::clone(&self.0.status.wake),
            Some(capture),
            ptr::from_mut(data.as_mut()).cast(),
        )?;
        Ok(Capture {
            stream,
            _process: data,
        })
    }

    pub(super) fn playback(
        self: &Rc<Self>,
        callback: impl FnMut(&mut [f32]) + Send + 'static,
    ) -> Playback {
        let mut data = Box::new(Box::new(callback) as PlaybackCallback);
        self.0
            .set_process(Some(playback), ptr::from_mut(data.as_mut()).cast());
        Playback {
            source: Rc::clone(self),
            _process: data,
        }
    }
}

pub(super) struct Capture {
    stream: Stream,
    _process: Box<CaptureCallback>,
}

impl Capture {
    pub(super) fn check(&self) -> Result<()> {
        self.stream.check()
    }
}

pub(super) struct Playback {
    pub(super) source: Rc<Source>,
    _process: Box<PlaybackCallback>,
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.source.0.set_process(None, ptr::null_mut());
    }
}
