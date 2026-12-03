# Releases

Publish the Linux archive and Windows executable together under a shared tag such as `v1.0.0`. Keep the tag version in sync with `Cargo.toml` and build both packages from the same commit on `main`.

## Linux x86-64

The package targets glibc 2.39 or newer, such as Ubuntu 24.04 or Debian 13. It needs a Linux desktop with OpenGL, ALSA, and PulseAudio or the PulseAudio compatibility service from PipeWire. NoiseTrim creates its own virtual microphone using that service.

Download the archive and checksum from the corresponding GitHub release. Run these commands in the directory containing both downloads.

```bash
sha256sum -c noisetrim-1.0.0-linux-x86_64.tar.gz.sha256
tar -xzf noisetrim-1.0.0-linux-x86_64.tar.gz
mkdir -p "$HOME/.local"
cp -a noisetrim-1.0.0-linux-x86_64/. "$HOME/.local/"
"$HOME/.local/bin/noisetrim"
```

The application-menu entry runs `noisetrim` from `PATH`. Include `~/.local/bin` in your desktop session’s `PATH` when using that entry.

Run **Prepare Linux release** from the repository's **Actions** tab to build, test, and attach the archive and checksum to the shared `v<version>` draft. Leave the source input blank to package the workflow commit. An existing draft must point to the same commit.

To prepare the files locally, build and test on Ubuntu 24.04 with the Rust version in the [build workflow](../.github/workflows/ci.yml). Install `libasound2-dev`, `pkg-config`, and [cargo-about 0.9.3](https://github.com/EmbarkStudios/cargo-about/releases/tag/0.9.3) on the build machine. Run from the repository root.

```bash
cargo fetch --locked
cargo test --release --locked
cargo build --release --locked
scripts/package-linux.sh
```

Upload the archive and its `.sha256` file from `dist/` to the shared draft. Test on a desktop with a second app using **NoiseTrim Microphone**. Preserve the `-linux-x86_64.tar.gz` suffix so NoiseTrim can find the download.

## Windows x64

Download the Windows x64 `.exe` and double-click it to open NoiseTrim. It targets x64 Windows 10 build 19041 and later, including Windows 11. Keep the executable at a fixed path if you use **Start with the system**. For use as a microphone in other apps, install a virtual audio cable and select its playback device in NoiseTrim. [VB-CABLE download](https://vb-audio.com/Cable/)

1. Run **Build Windows executable** in GitHub Actions and download the executable artifact.
2. Launch it on Windows x64 and test routing with an installed virtual audio cable. Choose the cable's playback device in NoiseTrim and record from its paired recording device. With VB-CABLE, the playback device is **CABLE Input** and the recording device is **CABLE Output**.
3. Use the shared `v<version>` draft targeting the build run's commit. Run **Build Windows executable** again with that successful run ID in `draft_from_run` to attach the executable and its SHA-256 checksum. Keep the `-windows-x64.exe` suffix so NoiseTrim recognizes the update.
4. Publish the draft once the Linux and Windows files and their checksums are attached.

To build locally, use an x64 Developer PowerShell with the Windows SDK, Rust with the `x86_64-pc-windows-msvc` target, and `cargo-about` 0.9.3 installed with the `cli` feature. The build writes the executable to `dist` with the C runtime statically linked and license notices embedded in the executable's resources.

```powershell
windows/build-portable.ps1
```

## GitHub access and updates

The build workflows use GitHub-hosted runners and GitHub’s built-in workflow token. GitHub Actions sets `GITHUB_REPOSITORY` to the repository that builds the app. NoiseTrim uses that repository for update checks and downloads. For local builds it defaults to `Drakicy/NoiseTrim`. Set `GITHUB_REPOSITORY` to `OWNER/REPOSITORY` before building locally for a different repository.

**Update now** uses the release's executable or Linux archive and the matching `.sha256` asset. Publish both assets together for each platform. For Linux, keep the archive layout produced by `scripts/package-linux.sh` so the app can extract `bin/noisetrim`. If releases move to a new GitHub repository, install 1.0.0 from that repository manually once to switch future update checks to it.
