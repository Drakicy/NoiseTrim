use std::{
    collections::HashMap,
    process,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    time::Duration,
};

use anyhow::{Result, ensure};
use cpal::{DeviceId, HostId};
use windows::Win32::{
    Foundation::{ERROR_NOT_FOUND, RPC_E_CHANGED_MODE, RPC_E_DISCONNECTED},
    Media::Audio::{
        AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_RESOURCES_INVALIDATED,
        AUDCLNT_E_SERVICE_NOT_RUNNING, AudioSessionDisconnectReason, AudioSessionState,
        AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE_ACTIVE,
        IAudioSessionControl, IAudioSessionControl2, IAudioSessionEvents, IAudioSessionEvents_Impl,
        IAudioSessionManager2, IAudioSessionNotification, IAudioSessionNotification_Impl,
        IMMDevice, IMMDeviceEnumerator, IMMEndpoint, MMDeviceEnumerator, eCapture,
    },
    System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoCreateInstance,
        CoInitializeEx, CoTaskMemFree, CoUninitialize,
    },
};
use windows_core::{
    AgileReference, BOOL, GUID, HRESULT, HSTRING, Interface, PCWSTR, Ref, implement,
};

use super::ListenerSignal;

mod pairing;
mod stream;
pub(super) use stream::{AudioPriority, Direction, LowLatencyStream};

struct ComApartment;

impl ComApartment {
    fn new() -> Result<Self> {
        // Core Audio delivers session creation notifications to MTA clients.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

type SessionReference = AgileReference<IAudioSessionControl>;

pub(super) fn detect_listener(output: &str, input: Option<&str>) -> Result<Option<String>> {
    // The device picker may already have initialized COM. Read-only endpoint queries
    // can use the current apartment, and must balance only successful initializations.
    let status = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let _apartment = if status == RPC_E_CHANGED_MODE {
        None
    } else {
        status.ok()?;
        Some(ComApartment)
    };
    Ok(recording_device_for_output(output, input)?.map(|device| device.to_string()))
}

fn recording_device_for_output(output: &str, input: Option<&str>) -> Result<Option<DeviceId>> {
    let output: DeviceId = output.parse()?;
    let input = input.map(str::parse::<DeviceId>).transpose()?;
    if output.host() != HostId::Wasapi {
        return Ok(None);
    }
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let input = input.as_ref().map_or("", DeviceId::id);
    Ok(
        pairing::find_recording_endpoint(&enumerator, output.id(), input)?
            .map(|id| DeviceId::new(HostId::Wasapi, id)),
    )
}

#[implement(IAudioSessionNotification)]
struct NewSession {
    send: Sender<windows_core::Result<SessionReference>>,
    signal: Arc<ListenerSignal>,
}

impl IAudioSessionNotification_Impl for NewSession_Impl {
    fn OnSessionCreated(&self, session: Ref<'_, IAudioSessionControl>) -> windows_core::Result<()> {
        if self
            .send
            .send(session.ok().and_then(AgileReference::new))
            .is_ok()
        {
            self.signal.notify();
        }
        Ok(())
    }
}

#[implement(IAudioSessionEvents)]
struct SessionEvents(Arc<ListenerSignal>);

impl IAudioSessionEvents_Impl for SessionEvents_Impl {
    fn OnStateChanged(&self, _: AudioSessionState) -> windows_core::Result<()> {
        self.0.notify();
        Ok(())
    }

    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> windows_core::Result<()> {
        self.0.notify();
        Ok(())
    }

    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, _: *const GUID) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnChannelVolumeChanged(
        &self,
        _: u32,
        _: *const f32,
        _: u32,
        _: *const GUID,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> windows_core::Result<()> {
        Ok(())
    }
}

struct WatchedSession {
    control: IAudioSessionControl,
    events: Option<IAudioSessionEvents>,
}

impl Drop for WatchedSession {
    fn drop(&mut self) {
        if let Some(events) = &self.events {
            let _ = unsafe { self.control.UnregisterAudioSessionNotification(events) };
        }
    }
}

pub(super) struct CaptureWatch {
    device: IMMDevice,
    manager: IAudioSessionManager2,
    notifications: IAudioSessionNotification,
    new_sessions: Receiver<windows_core::Result<SessionReference>>,
    sessions: HashMap<String, WatchedSession>,
    signal: Arc<ListenerSignal>,
    // Drop the COM interfaces before uninitializing the apartment.
    _apartment: ComApartment,
}

impl CaptureWatch {
    pub(super) fn for_input(input: &str, signal: &Arc<ListenerSignal>) -> Result<Self> {
        let id: DeviceId = input.parse()?;
        ensure!(
            id.host() == HostId::Wasapi,
            "Choose a Windows recording endpoint"
        );
        Self::new(&id, ComApartment::new()?, signal)
    }

    pub(super) fn for_output(
        output: &str,
        input: &str,
        signal: &Arc<ListenerSignal>,
    ) -> Result<Option<Self>> {
        let apartment = ComApartment::new()?;
        let Some(id) = recording_device_for_output(output, Some(input))? else {
            return Ok(None);
        };
        Self::new(&id, apartment, signal).map(Some)
    }

    fn new(
        capture: &DeviceId,
        apartment: ComApartment,
        signal: &Arc<ListenerSignal>,
    ) -> Result<Self> {
        // Activate the recording endpoint's session manager without opening a stream.
        let device = unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            enumerator.GetDevice(&HSTRING::from(capture.id()))?
        };
        check_active(&device)?;
        let manager: IAudioSessionManager2 = unsafe {
            let endpoint: IMMEndpoint = device.cast()?;
            ensure!(
                endpoint.GetDataFlow()? == eCapture,
                "Choose a recording endpoint"
            );
            device.Activate(CLSCTX_ALL, None)?
        };
        let (send, new_sessions) = mpsc::channel();
        let notifications = NewSession {
            send,
            signal: signal.clone(),
        }
        .into();
        unsafe { manager.RegisterSessionNotification(&notifications)? };
        let mut watch = Self {
            device,
            manager,
            notifications,
            new_sessions,
            sessions: HashMap::new(),
            signal: signal.clone(),
            _apartment: apartment,
        };

        // The initial enumeration arms notifications and includes existing recorders.
        let snapshot = unsafe { watch.manager.GetSessionEnumerator()? };
        for index in 0..unsafe { snapshot.GetCount()? } {
            watch.add_session(unsafe { snapshot.GetSession(index)? })?;
        }
        Ok(watch)
    }

    fn add_session(&mut self, session: IAudioSessionControl) -> Result<()> {
        let details: IAudioSessionControl2 = session.cast()?;
        if unsafe { details.GetProcessId()? } != process::id() {
            let raw = unsafe { details.GetSessionInstanceIdentifier()? };
            let id = unsafe { raw.to_string() };
            unsafe { CoTaskMemFree(Some(raw.0.cast())) };
            self.sessions.entry(id?).or_insert_with(|| {
                let events: IAudioSessionEvents = SessionEvents(self.signal.clone()).into();
                let events = unsafe { session.RegisterAudioSessionNotification(&events) }
                    .ok()
                    .map(|()| events);
                WatchedSession {
                    control: session,
                    events,
                }
            });
        }
        Ok(())
    }

    pub(super) fn is_listened_to(&mut self) -> Result<bool> {
        check_active(&self.device)?;
        while let Ok(session) = self.new_sessions.try_recv() {
            self.add_session(session?.resolve()?)?;
        }
        let mut listening = false;
        self.sessions
            .retain(|_, session| match unsafe { session.control.GetState() } {
                Ok(state) if state == AudioSessionStateActive => {
                    listening = true;
                    true
                }
                Ok(state) => state != AudioSessionStateExpired,
                Err(_) => false,
            });
        Ok(listening)
    }

    pub(super) fn poll_interval(&self) -> Duration {
        if self
            .sessions
            .values()
            .any(|session| session.events.is_none())
        {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(1)
        }
    }
}

fn check_active(device: &IMMDevice) -> Result<()> {
    if unsafe { device.GetState()? } != DEVICE_STATE_ACTIVE {
        return Err(cpal::Error::from(cpal::ErrorKind::DeviceNotAvailable).into());
    }
    Ok(())
}

pub(super) fn can_reconnect(error: &anyhow::Error) -> bool {
    const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;
    error
        .downcast_ref::<windows_core::Error>()
        .is_some_and(|error| {
            let code = error.code();
            matches!(
                code,
                AUDCLNT_E_DEVICE_INVALIDATED
                    | AUDCLNT_E_RESOURCES_INVALIDATED
                    | AUDCLNT_E_SERVICE_NOT_RUNNING
                    | RPC_E_DISCONNECTED
            ) || code == HRESULT::from_win32(ERROR_NOT_FOUND.0)
                || code == HRESULT::from_win32(RPC_S_SERVER_UNAVAILABLE)
        })
}

impl Drop for CaptureWatch {
    fn drop(&mut self) {
        let _ = unsafe {
            self.manager
                .UnregisterSessionNotification(&self.notifications)
        };
    }
}
