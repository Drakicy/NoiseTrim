# <img src="assets/noisetrim.png" width="40" height="40" align="absmiddle" alt=""> NoiseTrim

NoiseTrim is a real-time microphone noise reduction app for Windows and Linux. It reduces rumble and background noise and can mute the output during pauses in speech. Audio processing runs locally, with the models included in the executable.

![NoiseTrim 1.1.6 on Linux processing a demo microphone feed with all three stages on](docs/images/noisetrim.png)

## Audio examples

These recordings come from NoiseTrim's paired speech tests. The processed clips use the default settings, with all three stages on and input and output gain at 0 dB. The processing delay is trimmed so each pair has the same duration.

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

Choose **None** under **Listener device** to process continuously while **On**. Select the recording device as the listener to process on demand. NoiseTrim uses system audio notifications to open capture and playback when an app starts recording from that device and releases both when the last recorder stops.

If a selected audio device disconnects, NoiseTrim retries the same device in the background and resumes when the route is available.

## Processing controls

| Control | What it does |
| --- | --- |
| **Low-cut filter** | Reduces low-frequency rumble with an adjustable cutoff. |
| **Noise reduction** | Reduces background noise at the selected strength. |
| **Voice isolation** | Gates the output based on speech detection. Adjust the speech threshold and speech hold to suit your microphone. |

Switch each stage on or off independently. The graphs show input and output levels over time, and the output meter shows the level sent to the selected device. **Input gain** and **Output gain** adjust levels before and after processing in whole-decibel steps.

## Signal processing

The low-cut signal feeds both DPDFNet-2 and Silero. DPDFNet-2 cleans the audio, and Silero supplies speech scores that control the gate on the aligned output.

```mermaid
---
config:
  flowchart:
    nodeSpacing: 20
    rankSpacing: 22
---
flowchart TD
    Mic(["Microphone input<br/>48 kHz mono · 10 ms blocks"]) --> In["Input gain"]
    In --> Low["Low-cut filter<br/>Butterworth"]
    Low --> Denoise["Noise reduction<br/>DPDFNet-2 · 50 ms path"]
    Low --> VAD["Speech detection<br/>16 kHz · Silero VAD"]
    Denoise --> Align["Alignment buffer<br/>22 ms with Voice isolation"]
    Align --> Gate["Voice isolation gate"]
    VAD -. Score every 32 ms ..-> Gate
    Gate --> Out["Output gain"]
    Out --> Device(["Selected output device"])
```

1. **Input gain** adjusts the signal before filtering. The range is −24 to +24 dB in 1 dB steps, with 0 dB by default.
2. **Low-cut filter** applies a second-order Butterworth high-pass filter with a 12 dB/octave roll-off. The default cutoff is 80 Hz and can be set from 40 to 200 Hz.
3. **Noise reduction** uses DPDFNet-2 at 48 kHz. A peak-limited boost brings quiet input toward −30 dBFS RMS, and NoiseTrim reverses that boost after the denoiser's delay. **Strength** sets the attenuation limit. At 0 dB, the signal bypasses enhancement. At the 100 dB default, the model runs at full strength. Intermediate values mix in a delay-aligned copy of the input. [DPDFNet on GitHub](https://github.com/ceva-ip/DPDFNet)
4. **Speech detection** takes the low-cut signal before denoising. A 63-tap low-pass filter converts this branch from 48 to 16 kHz, and a peak-limited boost brings quiet detector input toward −32 dBFS RMS. Silero VAD v6.3 estimates speech probability every 32 ms from 512 new samples, 64 samples of preceding audio, and its recurrent state. The detector's boost only applies to this branch. [Silero VAD on GitHub](https://github.com/snakers4/silero-vad/releases/tag/v6.3)
5. **Voice isolation gate** opens after one 32 ms frame at or above the speech threshold. The opening threshold defaults to 60%, which puts the closing threshold 15 percentage points lower at 45%. Both edges compute extra time as `32 ms × clamp(1 − (threshold − score) / 0.15, 0, 1)`.

   At opening, the threshold is the opening threshold and the score is from the preceding frame. The extra time is the amount of lead-in to preserve. The 8 ms fade-in starts after a wait of 32 ms minus that lead-in.

   **Speech hold** sets how many consecutive frames below the closing threshold confirm a pause. It defaults to 192 ms and adjusts from 32 to 512 ms in 32 ms steps. At closing, the threshold is the closing threshold and the score is from the first frame below it. Once the hold expires and buffered speech plays, the gate waits the extra time before starting the 16 ms fade-out. A new score at or above the closing threshold during that wait cancels the fade.
6. **Output gain** adjusts the gated signal from −24 to +24 dB in 1 dB steps, with 0 dB by default. Output samples are limited to full scale and resampled to the playback device's rate as needed.

When capture starts with **Voice isolation** on, the 50 ms denoising path and the 22 ms alignment buffer give 72 ms of processing delay. That covers one current 32 ms speech frame, one preceding frame, and the 8 ms fade-in. Capture starting with **Voice isolation** off uses the 50 ms path alone. Turning Voice isolation off during capture keeps the delay steady until the next stream starts. Turning it on from a shorter stream prepares a new buffer. Audio devices and playback buffering can add latency.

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
