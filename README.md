# <img src="assets/noisetrim.png" width="40" height="40" align="absmiddle" alt=""> NoiseTrim

NoiseTrim is a real-time microphone noise reduction app for Windows and Linux. It reduces rumble and background noise and offers optional echo cancellation and automatic level adjustment. Audio processing runs locally, with the model included in the executable.

![NoiseTrim on Linux showing live audio, the Auto level meter, and the processing controls](docs/images/noisetrim.png)

## Audio examples

These recordings come from NoiseTrim's paired speech tests. The processed clips shown here were generated with NoiseTrim 1.1.6 using its defaults. The processing delay is trimmed so each pair has the same duration.

| Background | Dataset SNR | Comparison | Original WAV | Processed WAV |
| --- | ---: | --- | --- | --- |
| Bus | 2.5 dB | [Before and after](docs/audio/bus-before-after.mp4) | [Before](tests/fixtures/voicebank/noisy/p232_005.wav) | [After](docs/audio/p232_005-after.wav) |
| Cafeteria | 0 dB | [Before and after](docs/audio/cafeteria-before-after.mp4) | [Before](tests/fixtures/voicebank/noisy/p226_008.wav) | [After](docs/audio/p226_008-after.wav) |
| Traffic | 0 dB | [Before and after](docs/audio/traffic-before-after.mp4) | [Before](tests/fixtures/voicebank/noisy/p226_042.wav) | [After](docs/audio/p226_042-after.wav) |

The recordings are from Cassia Valentini-Botinhao's noisy speech database and are licensed under CC BY 4.0. [Recording sources and license](tests/fixtures/SOURCES.md)

The Linux CI job publishes the WAV pairs and MP4 comparisons in the `noisetrim-audio-examples` artifact. Each MP4 plays the original clip followed by the processed clip. To regenerate the examples locally with FFmpeg and the DejaVu Sans fonts installed, run

```sh
cargo test --release --locked --test stage_quality export_readme_audio_examples -- --ignored --exact
bash scripts/export-audio-videos.sh
```

## Linux benchmark

NoiseTrim 1.1.5 ran in the tray on an AMD EPYC 9V74 VM with Debian 13 and PipeWire 1.4.2. The test replayed excerpts from the ten noisy speech fixtures in that release twice per setting at 48 kHz mono with a 10 ms PipeWire quantum. The low-cut filter and noise reduction were on for both settings. [Tested release](https://github.com/Drakicy/NoiseTrim/releases/tag/v1.1.5)

| Voice isolation | Median latency | Observed latency range | Average CPU usage |
| --- | ---: | ---: | ---: |
| Off | 62.9 ms | 61.9–63.9 ms | 7.7% |
| On (default) | 91.3 ms | 78.6–98.6 ms | 9.0% |

Latency was measured by matching speech from the virtual input to the NoiseTrim virtual microphone output. The range covers 20 matched clips per setting. CPU usage is for the NoiseTrim process, where 100% is one logical CPU. Results vary with hardware, audio devices, and buffer settings.

## Install

Get the Windows executable or Linux archive from [NoiseTrim Releases](https://github.com/Drakicy/NoiseTrim/releases).

- **Windows x64** · Run the portable `.exe`.
- **Linux x86-64** · Extract the archive and run `bin/noisetrim` from the extracted folder.

## Set up your microphone

1. Choose your physical microphone under **Input device**.
2. Switch to **Test** to hear the cleaned signal through your default speakers or headphones.
3. Choose an **Output device** and switch to **On**.

On Linux, choose **NoiseTrim Microphone** as the output in NoiseTrim and as the input in the app you want to use. On Windows, choose a virtual audio cable's playback device as the output in NoiseTrim and select its paired recording device as the input in the other app.

NoiseTrim automatically watches **NoiseTrim Microphone** on Linux. On Windows, selecting an output saves its paired recording endpoint under **Listener device** when the software audio adapter exposes exactly one playback endpoint and one recording endpoint. With a match, NoiseTrim opens capture and playback when an app starts recording and releases both when the last recorder stops. Without a selected listener, NoiseTrim processes continuously while **On**. Choose a recording device under **Listener device** to override detection.

For an external output on Linux, choose its paired recording device as the **Listener device**, or choose **None** to process continuously while **On**.

If a selected audio device disconnects, NoiseTrim retries the same device in the background and resumes when the route is available.

## Processing controls

| Control | What it does |
| --- | --- |
| **Echo cancellation** | Reduces speaker audio that leaks into your mic. **Speaker device** defaults to the system playback device. |
| **Rumble filter** | Reduces low-frequency rumble with an adjustable cutoff. |
| **Noise reduction** | Reduces background noise at the selected strength. |
| **Auto level** | Adjusts the cleaned mic toward the target marked on its live output meter. |

Switch each stage on or off independently. Echo cancellation and Auto level start off by default. The Echo cancellation and Noise reduction graphs and the output meter use a −100 to 0 dBFS scale.

## Signal processing

```mermaid
---
config:
  flowchart:
    nodeSpacing: 20
    rankSpacing: 22
---
flowchart TD
    Mic(["Microphone input<br/>48 kHz mono · 10 ms blocks"]) --> AEC["Echo cancellation<br/>Sonora AEC3"]
    Speakers(["Selected speaker playback"]) -. reference .-> AEC
    AEC --> Low["Rumble filter<br/>Butterworth"]
    Low --> Denoise["Noise reduction<br/>DPDFNet-2 · 50 ms path"]
    Denoise --> AGC["Auto level<br/>Target level and peak protection"]
    AGC --> Device(["Selected output device"])
```

1. **Echo cancellation** uses Sonora's Rust port of WebRTC AEC3. It estimates speaker leakage from the playback reference and suppresses the echo left after adaptive subtraction. NoiseTrim reads the selected speaker mix through WASAPI loopback on Windows and a PulseAudio-compatible sink monitor on Linux. It bypasses this stage in **Test** mode or when the reference is unavailable or points to NoiseTrim's own output. The reference stream follows capture and closes when the last listener stops. [Sonora](https://github.com/dignifiedquire/sonora)
2. **Rumble filter** applies a second-order Butterworth high-pass filter with a 12 dB/octave roll-off. The default cutoff is 80 Hz and can be set from 40 to 200 Hz.
3. **Noise reduction** uses DPDFNet-2 at 48 kHz. A peak-limited boost brings quiet input toward −30 dBFS RMS, and NoiseTrim reverses that boost after the denoiser's delay. **Strength** sets the attenuation limit. At 0 dB, the signal bypasses enhancement. At the 100 dB default, the model runs at full strength. Intermediate values mix in a delay-aligned copy of the input. [DPDFNet on GitHub](https://github.com/ceva-ip/DPDFNet)
4. **Auto level** tracks the RMS of the cleaned signal and adjusts it toward **−20 dBFS** by default. Its target ranges from −30 to −14 dBFS. Gain rises gradually, comes down faster, and stops adapting to signals below −65 dBFS. After a quiet pause it returns toward unity. Peak protection caps the stage's output at −1 dBFS.

The DPDFNet-2 path has 50 ms of processing delay. Active echo cancellation adds about 9 ms of algorithmic delay. Auto level runs on the existing block and adds no lookahead. Audio devices and playback buffering can add latency.

On Linux and Windows x64, DPDFNet-2 uses Ceva's bundled W7A8 kernels on CPUs with AVX2 and FMA. CPUs without those instructions use the built-in Tract implementation.

With PipeWire, NoiseTrim captures and exposes its virtual microphone directly in the same graph with a requested 10 ms quantum. Processing runs on a separate worker. The render queue starts with two 10 ms hops of lead at that quantum, fills a missed deadline with silence and discards late audio. PulseAudio routing remains available.

On Windows, NoiseTrim requests the shortest shared WASAPI period on compatible 48 kHz float devices and uses a 20 ms endpoint buffer on the standard shared path. CPAL handles other formats and endpoints. Playback starts with one device period plus 10 ms of processing headroom when the period is known. The queue compensates for drift between the two devices, and missed playback slots are filled with silence. After consecutive misses, it rebuilds a small buffer before resuming.

## App settings

- **Start with the system** starts NoiseTrim in the system tray when you sign in. If the tray is unavailable, NoiseTrim opens its window.
- **Check for updates automatically** checks at launch and once a day while the app runs. **Check now** checks on demand. When an update is available, **Update now** downloads and verifies it, replaces the executable, and reopens NoiseTrim.
- On desktops with a supported system tray, closing the window keeps NoiseTrim running in the tray. Use **Open** to restore the window or **Close** to quit.
- Starting NoiseTrim from its shortcut brings the existing window forward when it is already running.

## Build and test

```sh
cargo build --release --locked
cargo test --release --locked
```

Platform build requirements and packaging instructions are in the [release guide](docs/releases.md).

NoiseTrim is available under the [MIT license](LICENSE).
