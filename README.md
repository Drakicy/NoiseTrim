# <img src="assets/noisetrim.png" width="40" height="40" align="absmiddle" alt=""> NoiseTrim

NoiseTrim is a real-time microphone noise reduction app for Windows and Linux. It reduces rumble and background noise and can mute the output during pauses in speech. Audio processing runs locally, with the models included in the executable.

![NoiseTrim window showing microphone routing, gain, and the three processing stages](docs/images/noisetrim.png)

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
| **Voice isolation** | Gates the output based on speech detection. Adjust the threshold and speech hold to suit your microphone. |

Switch each stage on or off independently. The graphs show input and output levels over time, and the output meter shows the level sent to the selected device. **Input gain** and **Output gain** adjust levels before and after processing in whole-decibel steps.

## Signal processing

NoiseTrim converts microphone input to mono at 48 kHz and processes it in 10 ms blocks. The low-cut signal feeds two paths. DeepFilterNet cleans the audio, and Silero detects speech to control the gate on the cleaned output.

```mermaid
flowchart LR
    Mic["Microphone"] --> In["Input gain"] --> Low["Low-cut filter"]
    Low --> DF["DeepFilterNet 3"] --> Gate["Voice isolation gate"]
    Low --> VAD["Silero VAD (16 kHz)"]
    VAD -->|Speech probability| Gate
    Gate --> Out["Output gain"] --> Device["Selected output"]
```

1. **Input gain** adjusts the signal before filtering. The range is −24 to +24 dB in 1 dB steps, with 0 dB by default.
2. **Low-cut filter** applies a second-order Butterworth high-pass filter with a 12 dB/octave roll-off. The default cutoff is 80 Hz and can be set from 40 to 200 Hz.
3. **Noise reduction** runs DeepFilterNet 3 at 48 kHz. A peak-limited boost brings quiet input toward −30 dBFS RMS, and NoiseTrim reverses the boost after the model's 30 ms delay. **Strength** sets the attenuation limit. At 0 dB, the signal bypasses enhancement. At the 100 dB default, the model runs at full strength. Intermediate values mix in a delay-aligned copy of the input. [DeepFilterNet on GitHub](https://github.com/Rikorose/DeepFilterNet/tree/d375b2d8309e0935d165700c91da9de862a99c31)
4. **Speech detection** takes the low-cut signal before denoising. A 63-tap low-pass filter converts this branch from 48 to 16 kHz, and a peak-limited boost brings quiet detector input toward −32 dBFS RMS. Silero VAD v6.3 estimates speech probability every 32 ms from 512 new samples, 64 samples of preceding audio, and its recurrent state. The detector's boost only applies to this branch. [Silero VAD on GitHub](https://github.com/snakers4/silero-vad/releases/tag/v6.3)
5. **Voice isolation gate** opens the cleaned audio when speech probability reaches the threshold, which defaults to 60% and ranges from 20% to 85%. While open, it stays active down to 15 percentage points below the opening threshold. Gain rises over 15 ms. **Speech hold** keeps the gate open through short gaps for 200 ms by default and can be set from 80 to 500 ms. A 100 ms fade follows the hold.
6. **Output gain** adjusts the gated signal from −24 to +24 dB in 1 dB steps, with 0 dB by default. Output samples are limited to full scale and resampled to the playback device's rate as needed.

The chain adds 90 ms of processing delay when capture starts with **Voice isolation** on. This includes 30 ms for denoising and 60 ms for the gate to preserve the start of each phrase. Starting with **Voice isolation** off reduces the processing delay to 30 ms. Turning it off during capture keeps the delay steady until the next stream starts. Turning it on from a 30 ms stream briefly restarts capture and playback to prepare the gate buffer. Audio devices and playback buffering can add latency.

The playback queue starts with a target of at least 25 ms and can settle to 20 ms with small, stable playback callbacks. NoiseTrim increases the target for larger callbacks and underruns, then lowers it gradually as playback stabilizes.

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
