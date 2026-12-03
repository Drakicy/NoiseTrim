//! Owns the Linux audio-server modules for the lifetime of an armed session.
//! The control socket is separate from the audio streams.

use std::{
    env,
    ffi::{CStr, CString},
    fs::{self, File, OpenOptions},
    io::{BufReader, Read},
    os::unix::{fs::OpenOptionsExt, net::UnixStream},
    path::PathBuf,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use cpal::{DeviceId, HostId};
use pulseaudio::protocol::{
    self, AuthParams, AuthReply, Command, CommandTag, GetSourceInfo, LoadModuleParams, ModuleInfo,
    Prop, Props, PulseError, SetClientNameReply, SourceInfo, SourceOutputInfo, TagStructRead,
    TagStructReader,
};

pub const LABEL: &str = "NoiseTrim Microphone";
// Keep the system identifiers stable across upgrades so recorders keep their device selection.
pub const SOURCE: &str = "mic_cleaner_input";
pub const SINK: &str = "mic_cleaner_tunnel";
pub const SINK_MONITOR: &str = "mic_cleaner_tunnel.monitor";
pub const POLL_INTERVAL: Duration = Duration::from_millis(100);
const SINK_ARGS: &str = "sink_name=mic_cleaner_tunnel rate=48000 channels=1 channel_map=mono sink_properties=device.description=NoiseTrim_Tunnel";
const SINK_ARGS_CAPPED: &str = "sink_name=mic_cleaner_tunnel rate=48000 channels=1 channel_map=mono sink_properties=device.description=NoiseTrim_Tunnel norewinds=true";
const SOURCE_ARGS: &str = "master=mic_cleaner_tunnel.monitor source_name=mic_cleaner_input channels=1 channel_map=mono source_properties='device.description=\"NoiseTrim Microphone\"'";

const LEGACY_SINK_ARGS: &str = "sink_name=mic_cleaner_tunnel rate=48000 channels=1 channel_map=mono sink_properties=device.description=Mic_Cleaner_Tunnel";
const LEGACY_SINK_ARGS_CAPPED: &str = "sink_name=mic_cleaner_tunnel rate=48000 channels=1 channel_map=mono sink_properties=device.description=Mic_Cleaner_Tunnel norewinds=true";
const LEGACY_SOURCE_ARGS: &str = "master=mic_cleaner_tunnel.monitor source_name=mic_cleaner_input channels=1 channel_map=mono source_properties='device.description=\"Mic Cleaner Virtual Mic\"'";

struct Control {
    socket: BufReader<UnixStream>,
    version: u16,
    sequence: u32,
}

impl Control {
    fn connect() -> Result<Self> {
        let path = pulseaudio::socket_path_from_env().context(
            "Start PulseAudio or PipeWire's PulseAudio service to use the virtual microphone",
        )?;
        let stream = UnixStream::connect(&path)
            .with_context(|| format!("Connect to audio server at {}", path.display()))?;
        stream.set_read_timeout(Some(Duration::from_secs(1)))?;
        stream.set_write_timeout(Some(Duration::from_secs(1)))?;
        let mut control = Self {
            socket: BufReader::new(stream),
            version: protocol::MAX_VERSION,
            sequence: 0,
        };
        let cookie = pulseaudio::cookie_path_from_env()
            .and_then(|path| fs::read(path).ok())
            .unwrap_or_else(|| vec![0; 256]);
        let auth: AuthReply = control.query(Command::Auth(AuthParams {
            version: control.version,
            supports_shm: false,
            supports_memfd: false,
            cookie,
        }))?;
        control.version = control.version.min(auth.version);
        let mut props = Props::new();
        props.set(Prop::ApplicationName, CString::from(c"NoiseTrim tunnel"));
        let _: SetClientNameReply = control.query(Command::SetClientName(props))?;
        Ok(control)
    }

    fn send(&mut self, command: Command) -> Result<()> {
        self.sequence = self.sequence.wrapping_add(1);
        protocol::write_command_message(
            self.socket.get_mut(),
            self.sequence,
            &command,
            self.version,
        )?;
        Ok(())
    }

    fn reply<T>(
        &mut self,
        parse: impl FnOnce(&mut TagStructReader<'_>) -> Result<T>,
    ) -> Result<Option<T>> {
        let descriptor = protocol::read_descriptor(&mut self.socket)?;
        ensure!(
            descriptor.channel == u32::MAX
                && descriptor.length <= protocol::MAX_MEMBLOCKQ_LENGTH as u32,
            "Invalid audio-server control packet"
        );
        let mut bytes = vec![0; descriptor.length as usize];
        self.socket.read_exact(&mut bytes)?;
        let mut payload = bytes.as_slice();
        let mut reader = TagStructReader::new(&mut payload, self.version);
        let tag: CommandTag = reader.read_enum()?;
        ensure!(
            reader.read_u32()? == self.sequence,
            "Unexpected audio-server reply sequence"
        );
        match tag {
            CommandTag::Error => {
                let error: PulseError = reader.read_enum()?;
                Err(protocol::ProtocolError::ServerError(error).into())
            }
            CommandTag::Reply if reader.has_data_left()? => parse(&mut reader).map(Some),
            CommandTag::Reply => Ok(None),
            _ => bail!("Unexpected audio-server reply {tag:?}"),
        }
    }

    fn query<T: TagStructRead>(&mut self, command: Command) -> Result<T> {
        self.send(command)?;
        self.reply(|reader| Ok(reader.read()?))?
            .context("Empty audio-server reply")
    }

    fn list<T: TagStructRead>(&mut self, command: Command) -> Result<Vec<T>> {
        self.send(command)?;
        let entries = self.reply(|reader| {
            let mut entries = Vec::new();
            while reader.has_data_left()? {
                entries.push(reader.read()?);
            }
            Ok(entries)
        })?;
        Ok(entries.unwrap_or_default())
    }

    fn has_recorders(&mut self, source_index: u32) -> Result<bool> {
        let streams: Vec<SourceOutputInfo> = self.list(Command::GetSourceOutputInfoList)?;
        Ok(streams
            .iter()
            .any(|stream| stream.source_index == source_index && !stream.corked))
    }

    fn load(&mut self, name: &CStr, arguments: &str) -> Result<u32> {
        self.send(Command::LoadModule(LoadModuleParams {
            name: name.into(),
            arguments: Some(CString::new(arguments)?),
        }))?;
        self.reply(|reader| Ok(reader.read_u32()?))?
            .context("Missing audio module ID")
    }

    fn unload(&mut self, module: u32) -> Result<()> {
        self.send(Command::UnloadModule(module))?;
        self.reply(|_| Ok(()))?;
        Ok(())
    }
}

pub(super) struct CaptureWatch {
    control: Control,
    source_index: u32,
}

impl CaptureWatch {
    pub(super) fn for_input(input: &str) -> Result<Self> {
        let id: DeviceId = input.parse()?;
        ensure!(
            id.host() == HostId::PulseAudio,
            "Choose a PulseAudio recording device"
        );
        let mut control = Control::connect()?;
        let source: SourceInfo = control.query(Command::GetSourceInfo(GetSourceInfo {
            index: None,
            name: Some(CString::new(id.id())?),
        }))?;
        Ok(Self {
            control,
            source_index: source.index,
        })
    }

    pub(super) fn is_listened_to(&mut self) -> Result<bool> {
        self.control.has_recorders(self.source_index)
    }
}

pub struct VirtualMic {
    control: Control,
    sink_module: Option<u32>,
    source_module: Option<u32>,
    source_index: u32,
    _owner: File,
}

impl VirtualMic {
    pub fn new() -> Result<Self> {
        let runtime = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .context("XDG_RUNTIME_DIR is required for virtual microphone ownership")?;
        let owner = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(runtime.join("mic-cleaner-audio.lock"))?;
        owner
            .try_lock()
            .context("Another app instance owns the virtual microphone")?;
        let mut control = Control::connect()?;

        // Recover only modules created with this application's reserved names and arguments.
        let modules: Vec<ModuleInfo> = control.list(Command::GetModuleInfoList)?;
        for (name, args) in [
            (c"module-remap-source", SOURCE_ARGS),
            (c"module-remap-source", LEGACY_SOURCE_ARGS),
            (c"module-null-sink", SINK_ARGS),
            (c"module-null-sink", SINK_ARGS_CAPPED),
            (c"module-null-sink", LEGACY_SINK_ARGS),
            (c"module-null-sink", LEGACY_SINK_ARGS_CAPPED),
        ] {
            for module in &modules {
                if module.name.as_c_str() == name
                    && module
                        .argument
                        .as_ref()
                        .is_some_and(|arg| arg.to_bytes() == args.as_bytes())
                {
                    control
                        .unload(module.index)
                        .context("Remove stale virtual microphone module")?;
                }
            }
        }

        let mut endpoint = Self {
            control,
            sink_module: None,
            source_module: None,
            source_index: 0,
            _owner: owner,
        };
        // PulseAudio can cap the null sink to 50 ms. PipeWire rejects this
        // PulseAudio-specific option and uses its own scheduling quantum.
        let sink = match endpoint.control.load(c"module-null-sink", SINK_ARGS_CAPPED) {
            Err(error)
                if matches!(
                    error.downcast_ref::<protocol::ProtocolError>(),
                    Some(protocol::ProtocolError::ServerError(_))
                ) =>
            {
                endpoint.control.load(c"module-null-sink", SINK_ARGS)
            }
            result => result,
        };
        endpoint.sink_module = Some(sink.context("Create virtual audio sink")?);
        endpoint.source_module = Some(
            endpoint
                .control
                .load(c"module-remap-source", SOURCE_ARGS)
                .context("Create virtual microphone source")?,
        );
        let source_name = CString::new(SOURCE)?;
        // PipeWire exports the node asynchronously after acknowledging load.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let source: Result<SourceInfo> =
                endpoint
                    .control
                    .query(Command::GetSourceInfo(GetSourceInfo {
                        index: None,
                        name: Some(source_name.clone()),
                    }));
            match source {
                Ok(source) => {
                    endpoint.source_index = source.index;
                    break;
                }
                Err(error)
                    if matches!(
                        error.downcast_ref::<protocol::ProtocolError>(),
                        Some(protocol::ProtocolError::ServerError(PulseError::NoEntity))
                    ) && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(error) => return Err(error).context("Find the registered virtual microphone"),
            }
        }
        Ok(endpoint)
    }

    pub fn sink_id(&self) -> DeviceId {
        DeviceId::new(HostId::PulseAudio, SINK)
    }

    pub fn is_listened_to(&mut self) -> Result<bool> {
        self.control.has_recorders(self.source_index)
    }
}

impl Drop for VirtualMic {
    fn drop(&mut self) {
        for module in [self.source_module, self.sink_module].into_iter().flatten() {
            if let Err(error) = self.control.unload(module) {
                eprintln!("Remove NoiseTrim audio module {module}: {error:#}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicU32, Ordering},
        thread,
        time::Instant,
    };

    use cpal::traits::{DeviceTrait, StreamTrait};
    use pulseaudio::protocol::SinkInputInfo;

    use super::*;
    use crate::{
        audio::{Route, Session, State, find_device},
        dsp::Params,
    };

    fn wait_for(mut condition: impl FnMut() -> Result<bool>) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if condition()? {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(25));
        }
        bail!("Virtual microphone did not reach the expected state")
    }

    #[test]
    #[ignore = "requires an isolated audio server and an input playing the speech fixture"]
    fn virtual_mic_opens_capture_only_for_uncorked_listeners() -> Result<()> {
        let input = env::var("NOISETRIM_TEST_INPUT")
            .or_else(|_| env::var("MIC_CLEANER_TEST_INPUT"))
            .context("Set NOISETRIM_TEST_INPUT to the CPAL test source ID")?;
        let mut server = Control::connect()?;
        let input_name = input.parse::<DeviceId>()?.id().to_owned();
        let physical: SourceInfo = server.query(Command::GetSourceInfo(GetSourceInfo {
            index: None,
            name: Some(CString::new(input_name)?),
        }))?;
        let mut capture_server = Control::connect()?;
        let mut capture_count = || -> Result<usize> {
            let streams: Vec<SourceOutputInfo> =
                capture_server.list(Command::GetSourceOutputInfoList)?;
            Ok(streams
                .iter()
                .filter(|entry| entry.source_index == physical.index)
                .count())
        };
        let mut playback_server = Control::connect()?;
        let mut playback_count = || -> Result<usize> {
            let streams: Vec<SinkInputInfo> =
                playback_server.list(Command::GetSinkInputInfoList)?;
            Ok(streams.len())
        };

        ensure!(
            capture_count()? == 0 && playback_count()? == 0,
            "Use an isolated test server with no prior audio streams"
        );
        let params = Params::default();
        let wait_state = |session: &mut Session, state| {
            wait_for(|| {
                session.update(params);
                ensure!(session.state != State::Failed, "{:?}", session.error);
                Ok(session.state == state)
            })
        };
        let mut session = Session::start(input.clone(), Route::VirtualMic, params, || {})?;
        wait_state(&mut session, State::Running).context("Start without a listener")?;
        wait_for(|| Ok(capture_count()? == 1 && playback_count()? == 1))
            .context("Keep capture and playback open with no recording clients")?;
        session.stop();
        wait_for(|| {
            session.update(params);
            Ok(session.is_finished() && capture_count()? == 0 && playback_count()? == 0)
        })?;

        let mut session = Session::start_virtual_mic_with_listener(input.clone(), params, || {})?;
        wait_state(&mut session, State::WaitingForListener)
            .context("Wait for the virtual source to register")?;
        ensure!(
            capture_count()? == 0 && playback_count()? == 0,
            "Audio streams opened before the selected listener started recording"
        );

        let endpoint = find_device(&DeviceId::new(HostId::PulseAudio, SOURCE))?;
        ensure!(
            endpoint.to_string() == LABEL,
            "Unexpected virtual microphone display name: {endpoint}"
        );
        let config = cpal::StreamConfig {
            sample_rate: 48_000,
            channels: 1,
            buffer_size: cpal::BufferSize::Fixed(480),
        };
        let frames_with_signal = std::sync::Arc::new(AtomicU32::new(0));
        let received = frames_with_signal.clone();
        let client = endpoint.build_input_stream(
            config,
            move |samples: &[f32], _| {
                let present = samples.iter().filter(|sample| sample.abs() > 0.005).count();
                received.fetch_add(present as u32, Ordering::Relaxed);
            },
            |error| eprintln!("test listener: {error}"),
            Some(Duration::from_secs(2)),
        )?;
        thread::sleep(POLL_INTERVAL * 2);
        session.update(params);
        ensure!(
            session.state == State::WaitingForListener
                && capture_count()? == 0
                && playback_count()? == 0,
            "A corked listener opened audio streams"
        );
        client.play()?;
        wait_state(&mut session, State::Running).context("Wait for active listener")?;
        ensure!(
            capture_count()? == 1,
            "No capture stream for active recording"
        );
        let mut max_in = -72.0_f32;
        wait_for(|| {
            session.update(params);
            ensure!(session.state == State::Running, "Audio stopped: {:?}", session.error);
            while let Ok(levels) = session.levels.pop() {
                max_in = max_in.max(levels.stages[0][0]);
            }
            Ok(frames_with_signal.load(Ordering::Relaxed) > 2_400)
        }).with_context(|| {
            format!(
                "Receive cleaned signal, got {} samples, input peaked at {max_in:.1} dBFS, dropouts {:?}",
                frames_with_signal.load(Ordering::Relaxed), session.dropouts()
            )
        })?;

        client.pause()?;
        wait_state(&mut session, State::WaitingForListener)
            .context("Wait for the paused listener to release audio streams")?;
        wait_for(|| Ok(capture_count()? == 0 && playback_count()? == 0))?;

        client.play()?;
        wait_state(&mut session, State::Running).context("Wait for active listener")?;
        drop(client);
        wait_state(&mut session, State::WaitingForListener)
            .context("Wait for the virtual source to register")?;
        wait_for(|| Ok(capture_count()? == 0 && playback_count()? == 0))?;

        session.stop();
        wait_for(|| {
            session.update(params);
            Ok(session.is_finished())
        })?;
        let sources: Vec<SourceInfo> = server.list(Command::GetSourceInfoList)?;
        ensure!(
            sources
                .iter()
                .all(|source| source.name.to_bytes() != SOURCE.as_bytes()),
            "Virtual mic persisted after stop"
        );

        let without_gate = Params {
            gate: false,
            ..params
        };
        let mut session = Session::start_listening(input, without_gate, || {})?;
        wait_for(|| {
            session.update(without_gate);
            ensure!(session.state != State::Failed, "{:?}", session.error);
            Ok(session.state == State::Running
                && capture_count()? == 1
                && playback_count()? == 1
                && session.output_db() > -48.0)
        })
        .context("Start local playback without voice isolation")?;
        while let Ok(levels) = session.levels.pop() {
            ensure!(
                levels.probability.is_none(),
                "Ran voice isolation while disabled"
            );
        }
        wait_for(|| {
            session.update(params);
            ensure!(session.state != State::Failed, "{:?}", session.error);
            Ok(std::iter::from_fn(|| session.levels.pop().ok())
                .any(|levels| levels.probability.is_some()))
        })
        .context("Enable voice isolation while local playback is running")?;
        let sources: Vec<SourceInfo> = server.list(Command::GetSourceInfoList)?;
        ensure!(
            sources
                .iter()
                .all(|source| source.name.to_bytes() != SOURCE.as_bytes()),
            "Local playback registered the virtual microphone"
        );
        session.set_metering(false);
        thread::sleep(POLL_INTERVAL);
        while session.levels.pop().is_ok() {}
        thread::sleep(POLL_INTERVAL);
        ensure!(
            session.levels.pop().is_err(),
            "Metering continued while hidden"
        );
        ensure!(capture_count()? == 1 && playback_count()? == 1);
        session.stop();
        wait_for(|| {
            session.update(params);
            Ok(session.is_finished() && capture_count()? == 0 && playback_count()? == 0)
        })?;
        Ok(())
    }
}
