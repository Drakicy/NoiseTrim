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

Choose **None** under **Listener device** to process continuously while **On**. Select the recording device as the listener to process on demand. NoiseTrim opens capture and playback when an app starts recording from that device and releases both when the last recorder stops.

## Processing controls

| Control | What it does |
| --- | --- |
| **Low-cut filter** | Reduces low-frequency rumble with an adjustable cutoff. |
| **Noise reduction** | Reduces background noise at the selected strength. |
| **Voice isolation** | Gates the output based on speech detection. Adjust the threshold and speech hold to suit your microphone. |

Switch each stage on or off independently. The graphs show input and output levels over time, and the output meter shows the level sent to the selected device. **Input gain** and **Output gain** adjust levels before and after processing in whole-decibel steps.

## App settings

- **Start with the system** opens NoiseTrim when you sign in.
- **Check for updates automatically** checks at launch and once a day while the app runs. **Check now** checks on demand. When an update is available, **Update now** downloads and verifies it, replaces the executable, and reopens NoiseTrim.
- On desktops with a supported system tray, closing the window keeps NoiseTrim running in the tray. Use **Open** to restore the window or **Close** to quit.

## Build and test

```sh
cargo build --release --locked
cargo test --release --locked
```

Platform build requirements and packaging instructions are in the [release guide](docs/releases.md).

NoiseTrim is available under the [MIT license](LICENSE).
