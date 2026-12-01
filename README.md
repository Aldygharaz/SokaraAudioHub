# Sokara Audio Hub

Real-time microphone noise suppression and vocal processing desktop application for Windows x64, written in Rust.

- **Latest release:** [Download from GitHub Releases](https://github.com/Aldygharaz/SokaraAudioHub/releases/latest)
- **Indonesian guide:** [`README.id.md`](README.id.md)

---

## Features

- **Native single-binary desktop app (`SokaraAudioHub.exe`):** built with `eframe` / `egui` (OpenGL hardware rendering) and static CRT linking (`+crt-static`), ~8.88 MB portable executable with no WebView2 or Visual C++ Redistributable installer required.
- **Offline local DSP pipeline (`sokara-core`):**
  - Sub-sonic DC blocker (~30 Hz) and 2nd-order Butterworth HPF (`60–100 Hz` per preset)
  - Hum removal (`Off`, `Auto`, `50 Hz`, `60 Hz`)
  - Preamp gain (`-12` to `+24 dB`) with soft-knee saturation guard
  - RNNoise neural noise suppression (`nnnoiseless`) with phase-aligned dry/wet mix
  - VAD-driven Schmitt trigger gate/expander, 4-band biquad EQ, Voice Match EQ, de-esser, de-reverb, ITU-R BS.1770 auto leveler, soft-knee compressor, and lookahead limiter
- **7 built-in voice presets + Bypass:** `Natural`, `Clear`, `Hangat`, `Streaming`, `Podcast`, `Meeting`, `Berisik`, `Bypass`.
- **Voice Test & Listen Monitor:** record a short clip to compare **Original** vs **With Sokara**, automatic raw-mic noise floor check (`Mic is noisy before Sokara`), and optional headset monitor (`Ctrl+L`) with VB-Cable feedback protection.
- **Desktop integration:** system tray controls, close-to-tray, optional Windows autostart, global mute shortcut, live latency/drift/underrun Diagnostics, and optional built-in install to `%LOCALAPPDATA%\Programs\Sokara Audio Hub\`.
- **Clock drift & latency guard (`sokara-audio`):** lock-free SPSC ring buffers (`rtrb`), PI clock-drift compensation, and latency trim guard after system stalls.

---

## Download & Setup (Windows 10 / 11 x64)

### 1. Install VB-Audio Virtual Cable (one-time)
Sokara routes cleaned audio into a virtual microphone cable so Discord, OBS, and Zoom can receive it.
- Download and install **VB-Audio Virtual Cable** from the official site: [https://vb-audio.com/Cable/](https://vb-audio.com/Cable/)
- Restart Windows if prompted after driver installation.

### 2. Download & Launch Sokara
1. Go to [**Releases**](https://github.com/Aldygharaz/SokaraAudioHub/releases/latest) and download `SokaraAudioHub-v0.16.0-win64-portable.zip` (or standalone `SokaraAudioHub.exe`).
2. Extract the archive and run `SokaraAudioHub.exe`.
3. Select your physical microphone in **Input**, keep **Output** set to `CABLE Input (VB-Audio Virtual Cable)`, and click the power orb to start.
4. Click **Voice test** to record and compare **Original** vs **With Sokara**.

> **Tip:** If Voice Test warns `Mic is noisy before Sokara`, check your Windows microphone **Audio enhancements** / **Voice clarity**, input level, and Microphone Boost (`0 dB`), then right-click the Sokara tray icon → **Quit** and reopen Sokara so the new Windows stream settings take effect.

### 3. Configure Your Apps
- **Discord:** `User Settings > Voice & Video` → Input Device: `CABLE Output (VB-Audio Virtual Cable)`. Turn off Krisp noise suppression and Automatic gain control.
- **OBS Studio:** Add `Audio Input Capture` → Device: `CABLE Output (VB-Audio Virtual Cable)`. Leave OBS mic filters off.
- **Zoom:** `Settings > Audio` → Microphone: `CABLE Output (VB-Audio Virtual Cable)`. Set background noise suppression to Low and uncheck `Automatically adjust volume`.

---

## Build from Source

Requires Rust toolchain (`stable`, `x86_64-pc-windows-msvc` on Windows).

```powershell
# Run workspace formatting, clippy, and unit/integration tests
# (SOKARA_SKIP_VOICE_FILES=1 skips optional private WAV regression fixtures)
$env:SOKARA_SKIP_VOICE_FILES = "1"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1

# Build standalone release executable
cargo build --release -p sokara-app
# Output: target\release\SokaraAudioHub.exe

# Or create portable ZIP package + SHA256SUMS.txt in release\
powershell -ExecutionPolicy Bypass -File scripts\package-release.ps1
```

### Offline CLI Processor (`sokara-cli`)
```powershell
cargo run --release -p sokara-cli -- input.wav output.wav streaming
```

---

## Repository Layout

```text
SokaraAudioHub/
├── Cargo.toml                 # Workspace config (v0.16.0, LTO + strip release profile)
├── Cargo.lock
├── LICENSE                    # MIT License
├── THIRD_PARTY_NOTICES.md     # Open-source & VB-Cable notices
├── docs/QUICKSTART.txt        # Bundled user quick-start text
├── scripts/
│   ├── build-release.ps1      # Local release build helper
│   ├── check-all.ps1          # Format, clippy, test & build gate
│   └── package-release.ps1    # Portable ZIP + SHA256 packager
└── crates/
    ├── sokara-core/           # Offline/real-time DSP chain (no OS audio dependencies)
    ├── sokara-audio/          # CPAL/WASAPI capture & render, SPSC rings, drift & latency guard
    ├── sokara-cli/            # Offline WAV batch processor & verify tool
    └── sokara-app/            # Native egui/eframe studio app, tray, hotkeys, Voice Test & IPC state
```

## License

Released under the [MIT License](LICENSE). See [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) for third-party dependency attributions.
