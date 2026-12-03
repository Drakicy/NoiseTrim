use std::{
    collections::HashMap,
    process,
    sync::mpsc::{self, Receiver, Sender},
};

use anyhow::{Result, ensure};
use cpal::{DeviceId, HostId};
use windows::Win32::{
    Media::Audio::{
        AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl,
        IAudioSessionControl2, IAudioSessionManager2, IAudioSessionNotification,
        IAudioSessionNotification_Impl, IMMDeviceEnumerator, IMMEndpoint, MMDeviceEnumerator,
        eCapture,
    },
    System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    },
};
use windows_core::{AgileReference, HSTRING, Interface, Ref, implement};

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

#[implement(IAudioSessionNotification)]
struct NewSession(Sender<windows_core::Result<SessionReference>>);

impl IAudioSessionNotification_Impl for NewSession_Impl {
    fn OnSessionCreated(&self, session: Ref<'_, IAudioSessionControl>) -> windows_core::Result<()> {
        let _ = self.0.send(session.ok().and_then(AgileReference::new));
        Ok(())
    }
}

pub(super) struct CaptureWatch {
    manager: IAudioSessionManager2,
    notifications: IAudioSessionNotification,
    new_sessions: Receiver<windows_core::Result<SessionReference>>,
    sessions: HashMap<String, IAudioSessionControl>,
    // Drop the COM interfaces before uninitializing the apartment.
    _apartment: ComApartment,
}

impl CaptureWatch {
    pub(super) fn for_input(input: &str) -> Result<Self> {
        let id: DeviceId = input.parse()?;
        ensure!(
            id.host() == HostId::Wasapi,
            "Choose a Windows recording endpoint"
        );
        Self::new(&id, ComApartment::new()?)
    }

    fn new(capture: &DeviceId, apartment: ComApartment) -> Result<Self> {
        // Activate the recording endpoint's session manager without opening a stream.
        let manager: IAudioSessionManager2 = unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDevice(&HSTRING::from(capture.id()))?;
            let endpoint: IMMEndpoint = device.cast()?;
            ensure!(
                endpoint.GetDataFlow()? == eCapture,
                "Choose a recording endpoint"
            );
            device.Activate(CLSCTX_ALL, None)?
        };
        let (send, new_sessions) = mpsc::channel();
        let notifications = NewSession(send).into();
        unsafe { manager.RegisterSessionNotification(&notifications)? };
        let mut watch = Self {
            manager,
            notifications,
            new_sessions,
            sessions: HashMap::new(),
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
            self.sessions.insert(id?, session);
        }
        Ok(())
    }

    pub(super) fn is_listened_to(&mut self) -> Result<bool> {
        while let Ok(session) = self.new_sessions.try_recv() {
            self.add_session(session?.resolve()?)?;
        }
        let mut listening = false;
        self.sessions
            .retain(|_, session| match unsafe { session.GetState() } {
                Ok(state) if state == AudioSessionStateActive => {
                    listening = true;
                    true
                }
                Ok(state) => state != AudioSessionStateExpired,
                Err(_) => false,
            });
        Ok(listening)
    }
}

impl Drop for CaptureWatch {
    fn drop(&mut self) {
        let _ = unsafe {
            self.manager
                .UnregisterSessionNotification(&self.notifications)
        };
    }
}
