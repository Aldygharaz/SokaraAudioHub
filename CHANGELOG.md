# Changelog — Sokara Audio Hub

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [0.16.0] - 2026-12-02

### Added
- **Latency trim guard (`sokara-audio`)**: Menambahkan `latency_trims: AtomicU64` dan mekanisme pemangkasan blok stale ketika isi output ring bertahan di atas `prime + 60 ms` selama 0,5 detik, lalu mereset drift controller setelah kembali ke `prime + 10 ms`.
- **Raw mic noise warning (`sokara-app`)**: Menambahkan `raw_mic_health()` di `voice_test.rs` dan peringatan kuning `Mic is noisy before Sokara` di panel Voice Test bila noise floor mikrofon mentah > `-55 dBFS` dengan SNR < `25 dB`.
- **Public GitHub Release & CI packaging**: Penambahan `LICENSE` (MIT), `THIRD_PARTY_NOTICES.md`, `docs/QUICKSTART.txt`, `scripts/package-release.ps1`, pembaruan `.github/workflows/ci.yml` (`SOKARA_SKIP_VOICE_FILES=1`), dan `.github/workflows/release.yml` untuk rilis portabel Windows x64.

### Changed
- Memulihkan alur audio `devices.rs`, `lib.rs`, `drift.rs` dan timer refresh device di `control.rs` untuk menjaga stabilitas audio dan mencegah kenaikan handle `audiodg.exe`.

---

## [0.16.0-alpha] - 2026-11-08

### Added
- **UI Studio Graphite & Amber di Jalur 2 (Native egui/eframe 1-Proses)**:
  - Transformasi 100% tampilan grafis egui menjadi desain studio mewah identik Jalur 1 (Graphite & Amber):
    - Layout studio 1000×680 zero-scroll dengan TopBar 46px, Hero 84px, 2-kolom SoundStage (`1fr`) + MainControls (`284px`), PresetGrid 76px (7 kartu lengkap dengan subjudul), dan StatusBar 30px.
    - 22 ikon vektor murni (Lucide-style) digambar langsung dengan egui Painter (tanpa karakter unicode/emoji).
    - Palette Graphite & Amber lengkap: radial canvas `#171A20` -> `#0B0C0F`, studio cards `#181B20` -> `#131519` dengan hairline border `rgba(255,255,255,0.06)`, inner highlight `0.035`, dan ambient card shadows.
    - PowerOrb 56px dengan 3 halo konsentris glow yang bernapas halus.
    - Custom StudioSlider dengan unipolar/bipolar gradient tracks, glowing circular thumb, dan floating numeric pill badge.
    - SoundStage dengan respon kurva RBJ biquad asli (150 Hz Q0.9, 300 Hz Q1, 3.2 kHz Q1, shelf 10 kHz) ber-glow emas dan 48-band smoothed FFT spectrum.
    - SlidingSheet 400–460px dari kanan dengan dark backdrop overlay untuk Voice Test, Diagnostics, Settings, Guide, dan Advanced.
  - Perbaikan Fungsional F1–F9:
    - **F1**: Memperbaiki pembacaan `StateEvent` flat JSON payload sehingga status engine dan PowerOrb sinkron real-time.
    - **F2**: Memperbaiki field MonitorEvent `enabled` sehingga Listen monitor dapat dimatikan/dihidupkan dengan benar via UI dan Ctrl+L.
    - **F3 & F3b**: Event diproses di `App::logic()` dan `AppEventSender` menggunakan `Arc<OnceLock<egui::Context>>` bersama sehingga hotkey, tray, dan update event langsung responsif tanpa menunggu mouse bergerak.
    - **F4 & F4b**: Pemutaran Voice Test A/B kini mengambil WAV riil dari `VoiceTestStore`, didekode sekali ke `Arc<Vec<f32>>` + 120-bar waveform envelope, dengan fractional resampling dan on-demand CPAL output stream.
    - **F5 & F5b**: Tray menu Quit kini menutup aplikasi dengan benar, dan Global Hotkey difilter hanya saat key down (Pressed).
    - **F6**: Error IpcResponse ditampilkan sebagai toast merah.
    - **F7 & F7b**: Eliminasi `settings.save()` dari UI, integrasi `launchAtLogin` registry untuk Windows autostart dan `humMode` live param.
    - **F8**: Spectrum rolling 1024-sample window dengan 30 fps conditional repaint saat ada animasi.
    - **F9**: Global hotkey dinamis diregistrasi ulang secara otomatis saat pengaturan shortcut diubah.
  - Pembersihan & Optimasi:
    - Menghapus dependensi `rust-embed` dan `mime_guess` serta modul `assets.rs`, memangkas ukuran binary ke ~8.5 MB.
    - 52 unit test `sokara-app` lulus (total 159 unit test workspace PASS).

---

## [0.15.0-alpha] - 2026-11-08

### Added
- **True Native Standalone Executable (Zero WebView2 / Single Process)**:
  - Menghilangkan ketergantungan pada runtime Chromium / Microsoft Edge WebView2, `tao`, dan `wry`.
  - Mengimplementasikan 100% antarmuka grafis desktop native Rust menggunakan `eframe` 0.37 dan `egui` 0.37 dengan akselerasi perangkat keras OpenGL (glow).
  - Di Windows Task Manager: terdeteksi murni sebagai **1 proses aplikasi standalone** (`SokaraAudioHub.exe (1)`) di bawah grup "Apps", dengan 0 child process dan 0 `msedgewebview2.exe`.
  - Audio Player Native: pemutaran rekaman Voice Test A/B comparison langsung diputar secara in-process melalui CPAL stream f32 mono tanpa server HTTP lokal atau browser audio element.
  - Interactive Sound Stage: visualisator spektrum FFT 48-band real-time (dry vs wet) dan 4-band EQ interaktif draggable node langsung dirender menggunakan egui painter.
  - Komponen Studio Lengkap: LED peak meter 24-segmen dengan peak-hold decay marker, PowerOrb glow status, 7 preset chips, Tone slider (-1.0 s/d +1.0), Preamp slider, Warmth slider, Denoise slider, dan Auto-Level selector.
  - Modal Dialog Native: Voice Test (5s record, A/B playback, LUFS auto-match, waveform scrubber), Diagnostics & Telemetry (Sound report 10s async, error logs, hardware info), Settings (Autostart, minimize to tray, mute chime, dehum mode, global hotkey), serta Streaming & Virtual Cable Guide.
  - System Tray & Hotkey: integrasi native `tray-icon` dan `global-hotkey` untuk Windows dengan single-instance mutex.

---

## [0.14.0-alpha] - 2026-11-08

### Added
- **P1 & P2: Perbaikan Perekaman & Pemutaran Suara ("Test my voice")**:
  - `VoiceTestSheet.tsx`: Atribut `src` pada elemen `<audio>` diisolasi hanya saat `audioReady` (`phase === 'done' && !!jobId && !!metrics?.validSpeech`). Menghilangkan error 404 preload saat proses rekam berjalan yang sebelumnya merusak elemen audio di Chromium/WebView2.
  - Elemen `<audio>` di-remount per job dengan `key` unik per `jobId` sehingga selalu bersih dari kegagalan state sebelumnya.
  - Metode `safePlay()`: retry `load()` bila elemen dalam state error, update status playing hanya saat pemutaran berhasil, dan dispatch error toast informatif jika pemutaran ditolak.
  - Toggle `matchLoudness`: mempertahankan posisi pemutaran dan state playing via event listener `loadedmetadata` tanpa me-reset waktu ke detik 0.
  - Penanganan event `phase: 'error'` dari backend kini memunculkan notifikasi toast informatif alih-alih ditelan diam-diam.
- **P3, L1, L2: Eksklusivitas Recorder (Mutual Exclusion) & Optimalisasi Alokasi**:
  - `recorder.rs`: Menambahkan `busy: AtomicBool`, `try_acquire() -> Option<RecorderLease>`, dan guard RAII `RecorderLease` yang me-reset status saat di-drop. Mencegah perekaman bertabrakan dan mengembalikan error `RECORDER_BUSY`.
  - Menghapus pemanggilan duplikat `start_recording` di `control.rs` (dijalankan satu kali oleh thread job).
  - L1: `cancel()` kini mengosongkan slot consumer lock dan buffer fallback untuk membebaskan alokasi ring buffer ~2 MB seketika.
  - L2: Flag `active` disetel `!sent_to_mailbox`, meniadakan fallback tap dan lock mutex di thread worker audio saat mailbox terpasang.
- **P4: Asynchronous Sound Report**:
  - `save_sound_report` diubah menjadi non-blocking: thread kontrol langsung membalas `{ "started": true }` (< 5 ms) dan menyerahkan proses rekam 10 detik ke background thread `sokara-report`.
  - Mengirimkan event asinkron `sound_report` ke UI; antarmuka `DiagnosticsSheet` menampilkan indikator "Recording 10 s..." (disabled) dan tombol Mute/Preset tetap responsif selama perekaman.
- **P5: Deteksi Keheningan Digital / Proteksi Privasi Windows**:
  - `voice_test.rs`: Mendeteksi keheningan digital (`peak < 3.0e-4` $\approx -70$ dBFS) dan menampilkan pesan panduan Windows Settings Privacy & mic mute jika mikrofon terblokir.
  - Pemetaan `NO_INPUT_DEVICE` ke pesan bahasa Inggris yang ramah.
- **P6: Anti-Hang StandaloneCapture**:
  - Menambahkan flag `failed` pada `StandaloneCapture`; jika konverter sample rate gagal, status `t_failed` dan `t_done` disetel seketika sehingga thread tidak berputar selamanya.
- **L3 & L4: Pengurangan Beban RAM & CPU (D1 Keputusan Bos)**:
  - L3: Kapasitas `VoiceTestStore` dibatasi ke `MAX_JOBS = 1` (~3 MB vs ~9 MB). Ditambahkan perintah IPC `clear_voice_tests` saat sheet ditutup.
  - L4: Perhitungan speech ratio diubah menjadi 1 pass K-weighting tanpa alokasi berulang per frame.
- **S1: Pembersihan Kode Usang & Pengerasan Endpoint**:
  - Menghapus route HTTP `/mictest/` dan varian IPC `run_mic_test` / `start_recording`. Kode lama diarsipkan ke `old usang/v013_legacy_mictest.rs.txt`.
- **R1: Unit Test Pengosongan Override Suara**:
  - Menambahkan unit test `set_preset_clears_sound_overrides` di `control.rs`.

---

## [0.13.0-alpha] - 2026-11-07

### Added
- **Bagian S: Suara Bulat (HD Podcast) & Anti-Resonansi "Ember"**:
  - `dereverb.rs`: VAD-aware suppression. Pipeline feeds `set_speech_prob(vad)` into DeReverb; suppression during speech frames is limited to max -3 dB (`floor_speech = 10^(-3/10)` $\approx 0.501$), preserving syllable decay tails while applying full suppression in pauses. 3-point spectral smoothing filter `[0.25, 0.5, 0.25]` eliminates musical noise and hollow bucket resonance. Supresi koefisien diperhalus: `beta = 0.4 + 0.8 * amount`.
  - `voice_match.rs`: Shallow cuts & broadcast body enhancement. Capped negative cuts on voice body (80–800 Hz) to `CUT_MAX = [-3.0, -2.0, -3.0, -3.0, -4.0, -6.0, -6.0, -6.0]` dB. Asymmetric boost limits tightened to `BOOST_MAX = [2.0, 3.0, 3.0, 2.0, 2.0, 2.5, 2.0, 2.0]` dB. Injected broadcast body bias `BODY_DB = [1.0, 1.5, 1.0, 0, 0, 0, 0, 0]` dB to provide natural fullness.
  - Retuned 7 presets:
    - **Podcast**: EQ `[+3.5, +0.5, +0.5, +0.5]`, room 0.3, vm 0.5, de-ess 0.4, tilt 0.0 (full, warm, broadcast-grade proximity body without muddiness).
    - **Warm**: EQ `[+2.5, -1.0, +0.5, 0.0]`, room 0.3, vm 0.5, de-ess 0.35, tilt -0.4.
    - **Natural**: EQ `[0.0, 0.0, 0.0, 0.0]`, room 0.3, vm 0.5, de-ess 0.35, tilt -0.1.
    - **Clear**: EQ `[-0.5, -1.0, +1.5, +1.0]`, room 0.3, vm 0.5, de-ess 0.4, tilt 0.0.
    - **Streaming**: EQ `[+1.5, -1.0, +1.5, +1.5]`, room 0.3, vm 0.5, de-ess 0.4, tilt 0.0.
    - **Meeting**: EQ `[-1.0, -1.5, +2.0, 0.0]`, room 0.45, vm 0.4, de-ess 0.35, tilt 0.0.
    - **Noisy Room**: EQ `[-0.5, -1.5, +2.5, +0.5]`, room 0.45, vm 0.5, de-ess 0.4, tilt 0.0.
  - Audio Demo Suite: Generated `Suara recordku\demo_v13\` featuring original raw voice, v0.12 baseline with bucket effect, and v0.13 Natural, Podcast, Warm, and Clear.
- **Bagian B: Bug Audit & Engine Resilience**:
  - **B1**: Preset click override reset: `SetPreset` clears overrides (`room_reduction = None; voice_match = None; de_ess = None; voice_tone = None;`) so selecting a preset immediately adopts preset defaults. Applied `soundDefaultsV13` one-time migration in `AppSettings`.
  - **B2**: Voice profile versioning: Added `target_ver: u8` to `VoiceProfile` (`VM_TARGET_VER = 2`). Legacy profiles with `target_ver < 2` are invalidated and re-learned safely.
  - **B3**: Live Voice Match gain preservation during reconnect: Persists telemetry gains to memory before tearing down the worker thread.
  - **B4**: Extracted `autostart_ready(settings, inputs, outputs) -> Option<(String, String)>` pure function with full test coverage.
  - **B5**: HTTP Range header suffix parser: Fixed `bytes=-N` handling to `(total_len - n, total_len.saturating_sub(1))`.
  - **B6**: Adaptive profile debounced save: Threshold increased to 0.5 dB and gated on `engine.voice_match_converged()`.
- **UI & Frontend**:
  - Synchronized Zustand store with effective preset values on preset selection.
  - Maintained bundle budget: JS gzip 41.58 KB / 70.00 KB, CSS gzip 5.76 KB / 6.00 KB.

---

## [0.12.0-alpha] - 2026-11-07

### Added
- **Bagian A: Suara "Set Dikit Lagi" & Sibilance Reduction**:
  - `deesser.rs`: Split-band real-time de-esser using 6.5 kHz RBJ band-pass ($Q=1$) and matched notch filter with zero latency and zero allocations. Fast 5 ms envelope compared against slow 300 ms/400 ms average with voice-level gating and -40 dBFS absolute threshold to attenuate sharp sibilance bursts without dulling steady voice brightness. Default amount 0.5 (up to 3 dB reduction). Positioned immediately after Leveler and before Limiter.
  - `voice_match.rs`: Asymmetric boost limits capping positive gain at `BOOST_MAX = [2.0, 3.0, 3.0, 3.0, 3.0, 4.0, 3.0, 3.0]` dB while preserving cuts down to -6.0 dB. Prevents low-end rumble pumping and nasal coloration on thin voices.
  - Tone tilt parameter (`voice_tilt`, -1.0 to +1.0, default 0.0): Smoothly shifts the target broadcast curve up to $\pm3$ dB around 1 kHz (`[-1, -0.8, -0.5, -0.2, 0.3, 0.6, 0.8, 1.0] * 3 dB`) without adding extraneous biquad filters.
  - Updated presets: Warm (`voice_tilt = -0.3`, `de_ess = 0.5`), Podcast (`voice_tilt = -0.2`, `de_ess = 0.6`), Natural/Clear/Streaming/Meeting/Noisy (`voice_tilt = 0.0`, `de_ess = 0.5`), Bypass (`de_ess = 0.0`). All presets verified at target $-18.0 \pm 1.5$ LUFS.
  - UI additions: Compact **Tone** slider (-1.0 Warmer <-> +1.0 Brighter) on main card directly under presets with `Sun` icon from `lucide-react`. Tone & De-ess sliders (0–100%) in Advanced Voice section. Diagnostics display `deEssDb`.
- **Bagian B: Bug Audit & Stabilitas**:
  - **B1**: Per-microphone Voice Match profile leak fix: `preload_voice_match_profile` called on all start paths (manual, initial autostart, periodic autostart, reconnect). Reset atomics on stop so unprofiled microphones initialize clean.
  - **B2**: LRU profile eviction via `VoiceProfile { gains: [f32; 8], last_used_unix: u64 }` with backward-compatible serde migration for legacy `[f32; 8]`. Evicts the least recently used profile when exceeding 16 microphones.
  - **B3**: Dynamic buffer loop in `get_process_command_line` starting at 4096 up to 65536 bytes on `STATUS_INFO_LENGTH_MISMATCH` (`0xC0000004`) / `STATUS_BUFFER_TOO_SMALL` (`0xC0000023`).
  - **B4**: Regression test hardening: `test_tonal_deviation_regression` locates voice files using `env!("CARGO_MANIFEST_DIR")` and panics if file is missing (bypassed only with `SOKARA_SKIP_VOICE_FILES=1`). Added `test_sibilance_regression` asserting 5–10 kHz sibilance peak $\le -0.5$ dB and RMS tonal $\le 3.0$ dB.
  - **B5**: Debounced profile persistence: Saves to disk only when at least one band diverges by $> 0.3$ dB from the stored profile, or on engine stop/shutdown.
  - **B6**: Non-blocking orphan WebView2 cleanup: Threaded join with 500 ms timeout logging `startup.orphan_wait_ms`.
  - **B7**: CSS budget optimization: Tailwind class pruning and component reuse keeping CSS gzip at 5.76 KB ($\le 5.80$ KB target).
- **Bagian C: Task Manager Closing**:
  - C.2: Parent process creation time validation (`GetProcessTimes`) ensuring parent process started earlier than self before detachment.
  - C.3: Setup Guide FAQ note explaining WebView2 child processes drawing the UI in Task Manager.

---

## [0.11.0-alpha] - 2026-11-07

### Added
- **A.3.1 & A.3.2 Voice Match & Room Reduction DSP Engine (`sokara-core`)**:
  - `voice_match.rs`: 8-band adaptive vocal correction toward broadcast curve (110, 195, 355, 710 Hz, 2.8k, 4.9k, 7.3k, 11 kHz shelf). Slew-rate limited to 0.5 dB per 0.5s speech, clamped to $\pm6$ dB ($\le +4$ dB for high frequencies $\ge 6$ kHz).
  - Per-microphone voice profile persistence in `settings.json` (`voiceProfiles: { "<mic_id>": [8 x f32] }`, max 16 mics). Immediate profile restoration on mic startup; instant clearing via "Reset voice learning" button.
  - `dereverb.rs`: Statistical late-reverb suppressor (Lebart/Habets) operating in STFT domain (960/480). Positioned *before* EQ and dynamic range control so compressors and levelers no longer lift room echo tails.
  - Pipeline delay matching: Total pipeline latency aligned to 1008 samples (21.0 ms: 480 RNNoise + 480 DeReverb + 48 Limiter). Bypass delay line (`bypass_delay` ring buffer of 480 samples) ensures sample-accurate alignment between processed and original audio paths.
- **A.3.5 Retuned Presets & Dynamics**:
  - Natural preset initialized netral `[0, 0, 0, 0]`, allowing Voice Match to perform adaptive correction.
  - Warm preset retuned to `[+2, -2, +1, 0]`, maintaining low-end warmth at 150 Hz while removing boxiness at 300 Hz.
  - Retuned Clear, Streaming, Podcast, Meeting, Noisy Room, and Bypass presets; all presets achieve target $-18 \pm 1.5$ LUFS.
  - Compressor release shortened from 120 ms to 80 ms.
  - Expander release shortened to 80 ms when gate is closing ($VAD < 0.3$).
  - Leveler freezes gain when $VAD < 0.4$.
- **A.3.7 Frontend Voice Suite**:
  - Advanced sheet: Voice Match slider (0–100%) with convergence status text (*"Learning your voice..."* / *"Matched to your mic"*) and "Reset voice learning" button using `RotateCcw` from `lucide-react`.
  - Advanced sheet: Room Reduction slider (0–100%) with explanatory tooltip.
  - Sound Stage: Overlayed thin Voice Match frequency response curve atop preset EQ curve.
  - Voice Test sheet: Displays *"Room echo −x dB"* metric and table column.
- **B.3 Task Manager Single App Integration (`sokara-app/src/process_info.rs`)**:
  - B.3.1 Diagnostics Process Info: PID, executable path, installation status, parent process name & PID via `CreateToolhelp32Snapshot`, AUMID, WebView2 child count, total WebView2 processes sharing data dir, window visibility, and minimized startup flag.
  - B.3.2 Host terminal/IDE auto-detach: Release builds detect execution under Antigravity, VS Code, PowerShell, Windows Terminal, etc. and spawn an independent instance via `explorer.exe`.
  - B.3.3 Clean WebView2 teardown & anti-orphan handling: Awaits browser process exit up to 2 seconds on quit/relaunch; waits up to 2 seconds for orphan instances on boot before initializing webview.
  - B.3.4 Explicit per-window Property Store: Injects `PKEY_AppUserModel_ID` (`Sokara.AudioHub`) and relaunch properties via `SHGetPropertyStoreForWindow`.
  - B.3.5 Setup Guide FAQ note clarifying background process placement when minimized to tray.

---

## [0.10.0-alpha] - 2026-11-07

### Added
- **D3 Chime Audio Subsystem (`sokara-audio/src/chime.rs`)**:
  - Dedicated two-tone synthesizer `make_two_tone` producing 2 x 60 ms tones at −24 dBFS (880 Hz / 660 Hz on mute, 660 Hz / 880 Hz on unmute) with 5 ms fade envelope preventing clicks.
  - Device output isolation: explicitly skips virtual audio devices ("cable", "vb-audio", "voicemeeter") to prevent chime audio from leaking into OBS or Discord microphone feeds.
  - Centralized triggering in control thread for both system tray (`tray_mute`) and global hotkey (`hotkey_mute`) mute actions.
  - Setting `mute_sound_confirm` defaulted to ON (true) with automatic one-time migration for existing users.
- **D4 USB Microphone Autostart & Extended Tooltip**:
  - Pending autostart state polling on 2-second device scan loops when idle, automatically initiating audio stream once USB/Bluetooth devices become ready after system boot.
  - Dynamic tray tooltips: *"Sokara Audio Hub · Waiting for microphone"* while waiting for hardware, switching to *"· Active"* when running and *"· Muted"* when muted.
  - Auto-start sound processing automatically enabled when enabling "Start with Windows".
- **R1 Instant Dual-Instance Activation**:
  - Replaced 3-second `WaitForSingleObject` timeout on secondary launches with a named event `Local\SokaraAudioHub.Relaunching`.
  - Secondary application instances now restore the running window and bring it to foreground instantly without delay.
- **R2 Resilient Standalone Installation & WebView2 Launch**:
  - Main loop explicitly drops webview and window handles with a 500 ms cooldown before spawning newly installed executable, releasing Edge user data locks.
  - 5-attempt startup retry loop (300 ms interval) for `WebViewBuilder::build()` with graceful error dialog on failure.
- **R3 Structured Hotkey Error Reporting & Auto-Revert**:
  - Automatically reverts `hotkey_mute.enabled` to `false` and persists setting to disk when shortcut registration fails.
  - Structured event payload `{ code: "IN_USE" | "INVALID", combo }` serialized safely via `serde_json::to_string`.
  - UI maps error code to user-friendly notice *"This shortcut is used by another app. Choose a different one."*.
- **R4 Main Thread Affinity for Mutex Management**:
  - Enforced main thread affinity (`debug_assert!`) for `release_single_instance_mutex()` guaranteeing Win32 `ReleaseMutex` is only invoked from the thread that acquired it.
- **R5 Cached Path Introspection**:
  - `is_running_installed()` and `is_dev_build()` cached in `OnceLock<bool>`, eliminating filesystem queries on status ticks.
- **R6 Standalone Capture Deadline**:
  - Added `seconds + 4s` timeout deadline to `capture_standalone_audio` loop, preventing thread hangs during microphone disconnects.
- **K3 System Resource Measurement Script**:
  - Automated PowerShell audit script `scripts/measure-footprint.ps1` measuring CPU percentage across all cores and total memory working set for all Sokara processes (including WebView2 descendants).

### Removed
- **D2 Update Feature & Banner**:
  - Removed `get_installed_version()`, `check_update_available()`, and `hasUpdate`/`installedVersion` fields from status and initial state per user requirement.
  - Settings UI displays only the clean "Install Sokara on this PC" banner for non-installed builds.

---

## [0.9.0-alpha] - 2026-11-07

### Added
- **I1 Install Contract & Dev Build Filtering**:
  - Backend sends `isInstalled` and `isDevBuild` in `build_status_json()` and root initial state.
  - UI `SettingsSheet` calculates banner visibility deterministically without fallback `?? true` and without `import.meta.env.DEV`, showing "Install Sokara on this PC" exclusively on non-installed release builds.
  - Rust↔UI fixture contract verification ensuring `isInstalled` and `isDevBuild` exist across initial state and status fixtures.
- **I2 Safe Single-Instance Hand-off & Relaunch**:
  - Global `SINGLE_INSTANCE` atomic storing Win32 mutex handle with `release_single_instance_mutex()`.
  - Clean `UserEvent::RelaunchInstalled` main loop lifecycle: saves window dimensions, shuts down engine, drops tray icon, releases mutex handle and shared memory HWND, and launches via `explorer.exe` before clean exit.
  - New instance waits up to 3 seconds (`WaitForSingleObject(3000)`) to acquire single-instance mutex before falling back to restoring previous window, eliminating the disappearing app issue.
- **M1 Real-time Mute & Bypass Synchronization**:
  - Supervisor thread loop tracks `(mute, bypass)` flags on every 250 ms tick, emitting `StateEvent` to the UI whenever mute/bypass changes.
  - Tray menu click and global hotkey route through single source of truth via IPC `set_param`.
  - UI Hero displays prominent red **MUTED** badge and updates mute button `aria-pressed` reactively.
  - Main window title synchronizes dynamically between `Sokara Audio Hub` and `Sokara Audio Hub (Muted)`. Tray tooltip synchronizes to `Sokara Audio Hub · Muted`.
- **H1 Discord-Safe Global Mute Shortcut**:
  - Changed default hotkey setting to OFF for new installations, avoiding collision with Discord's default global mute shortcut and Chrome profile switcher.
  - Default hotkey combination changed to `Ctrl+Alt+M`. Added combo picker in `SettingsSheet` supporting `Ctrl+Alt+M`, `Ctrl+Shift+F12`, and `Pause`.
  - Dynamic runtime registration/unregistration via `UserEvent::UpdateHotkey`, releasing old hotkeys immediately upon configuration change or disable.
  - User feedback toast when a selected shortcut is already registered by another application.
  - In-memory `AppSettings` state in main loop, eliminating redundant disk I/O on hotkey trigger and window close events.
- **V-B1 & V-B2 Voice Test Hardening & Latency Alignment**:
  - Cancelable recorder and deadline timeout (`seconds + 4s`) preventing indefinite hangs if the stream or engine terminates mid-recording.
  - 528-sample latency compensation (480-sample RNNoise frame + 48-sample Limiter lookahead) in `process_offline_warm` via initial sample draining, achieving sample-accurate time alignment for A/B comparison without transient bursts.
  - 3-band tone metrics calculation (`toneLowDb`, `toneMidDb`, `toneHighDb`) on detected voice frames.
  - Compact 1-line tonal summary in UI (*"Noise −xx dB · Warmer +x dB · Clearer +x dB"*) and improved guidance when spectral difference is subtle.
- **P1, P2, P3, P5 Engine & Scheduling Optimizations**:
  - Fixed game mode detection: only engages when fullscreen presentation is active AND Sokara is not focused (`fullscreen_state && !ui_focused`), preventing telemetry freezing when configuring settings over fullscreen media.
  - MMCSS characteristics caching (`avrt.dll` loaded once via `OnceLock`) and RAII cleanup with `MmcssGuard` invoking `AvRevertMmThreadCharacteristics` on DSP thread termination. Explicit EcoQoS disable on audio thread.
  - Peak-limited loudness matching: bounded gain to `(target_lufs - original_lufs).min(-1.0 - peak_db)` with soft tanh saturation clipping above 0.90 magnitude, eliminating digital distortion on boosted original playback.
  - Instant state & telemetry wake-up: snapshot emitted immediately upon window restore or game mode exit, eliminating telemetry lag.
- **D1, D2, D3, D4 Standalone App Enhancements**:
  - D1 WebView2 RAM reduction via Win32 COM `ICoreWebView2_19::SetMemoryUsageTargetLevel(LOW)` when minimized, hidden to tray, or running fullscreen games; restored to `NORMAL` when focused.
  - D2 Version upgrade detection: parses installed `DisplayVersion` from registry and renders dynamic update banner (*"Update installed Sokara (v0.8 → v0.9)"*) when running a newer executable.
  - D3 Mute shortcut confirmation chime: optional subtle system beep feedback via `MessageBeep` on hotkey toggle when enabled in settings.
  - D4 Auto-start engine on startup: automatically begins audio processing when `--minimized` if `auto_start` is enabled and known devices are present.

---

## [0.8.0] - 2026-11-07

### Added
- **R1 Low-CPU & Game Yielding**:
  - Event-driven DSP worker via thread park/unpark triggered directly by WASAPI input callbacks, eliminating 1 ms polling loops and CPU contention with games.
  - MMCSS task changed to "Audio" with `AVRT_PRIORITY_NORMAL`, eliminating aggressive `TIME_CRITICAL` scheduling and timer resolution overrides.
  - EcoQoS and `THREAD_PRIORITY_BELOW_NORMAL` background thread throttling for control, telemetry, voice test, and sound report threads.
  - Adaptive telemetry: 20 Hz when window is focused, 5 Hz when unfocused, and 0 Hz when minimized, hidden to tray, or running fullscreen games.
  - Fullscreen D3D game / presentation detection via native `SHQueryUserNotificationState`.
  - On-demand canvas drawing for `SoundStage` and `MiniMeter`: eliminated continuous `requestAnimationFrame` loops when idle or telemetry rate is reduced.
  - Optimized Goertzel De-Hum detector: 12 kHz decimation with 2-window measurement skips once decisions stabilize, reducing detector CPU time by over 75% without affecting audio filtering.
- **R2 Voice Test & Stability Bug Fixes**:
  - Voice Test A/B fair comparison: always reprocesses raw audio offline with fresh snapshots (`bypass=false`, `mute=false`) and a 1-second pipeline warm-up.
  - New objective `differenceDb` metric calculating exact spectral divergence between processed and original matched tracks.
  - HTTP Range (status 206 Partial Content) support for custom protocol `/mictest/...` and `/voice-test/...`.
  - Lock-free `LiveRecorder` using 10-second SPSC ring buffer (`rtrb`) replacing mutex contention in audio callbacks.
  - Event-driven System Tray via `EventLoopProxy` event handlers, eliminating `try_recv()` polling and synchronizing Mute/Bypass status two-ways.
  - Functional `closeToTray` setting hiding window and WebView2 without quitting.
  - Single-instance window restore via registered Win32 message `Sokara.AudioHub.Show`.
  - Smart Start Menu shortcut writer that only rewrites when target path changes.
- **R3 Standalone App Installation**:
  - One-click per-user installation to `%LOCALAPPDATA%\Programs\Sokara Audio Hub\` spawning via `explorer.exe` to appear as an independent application in Windows Task Manager.
  - "Install Sokara on this PC" banner in Settings with seamless self-launch and clean handoff.
- **R4 Supporting Integrations**:
  - F1: Global hotkey Mute (`Ctrl+Shift+M`) via `global-hotkey` crate.
  - F2: "Game mode" indicator in Status Bar and Diagnostics sheet.
  - F3: Automatic device reconnection upon unplug/replug.
  - F4: OBS Studio 5-step setup guide with one-click "Use for OBS" preset selector.
  - F5: Clean copy-diagnostics text report formatting.

---

## [0.7.0] - 2026-11-07

### Added
- **S1 Listen Audio Resampling**: `PullResampler` in `monitor.rs` pulling exact 480-sample blocks from Ring C with drift tracking, zero underrun on 44.1 kHz and 96 kHz devices, and `soft_clip` limiting.
- **S2 Capture Alignment**: `push_all_or_nothing` on input stream callbacks and `pop_aligned` on DSP worker consumer, eliminating frame split artifacts. Added carry buffer to `SmartChannelSelector::downmix` and dynamic 200 ms Ring A sizing.
- **S3 Auto De-Hum Engine**: Mains electrical noise removal (50 Hz and 60 Hz + up to 20 harmonics) with Goertzel prominence detection during quiet frames and smooth crossfaded notch cascade. Lowered Leveler max boost to 14 dB.
- **S4 Sound Report Diagnostics**: Added 10-second sound report IPC generating dry `raw_input.wav`, wet `processed.wav`, and diagnostic `info.json` to `%LOCALAPPDATA%\Sokara\reports\<timestamp>\` with native `open_folder` command.
- **S5 Windows App Registration & System Tray**:
  - Start Menu shortcut registered with AppUserModelID `Sokara.AudioHub`.
  - Windows Installed apps registry entry in `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\SokaraAudioHub`.
  - WebView2 user data moved to `%LOCALAPPDATA%\Sokara\WebView2`.
  - Native System Tray (`tray-icon`) with quick actions (Open, Mute, Original, Quit).
  - Single-instance protection via named mutex and shared memory HWND mapping (`Local\SokaraAudioHub.hwnd`).
  - `--uninstall` command line handler.
- **S6 CPU, Leak & Stability Fixes**:
  - L1: Replaced spin loops (`thread::yield_now()`) with `thread::sleep(Duration::from_millis(5))` and `2 ms`.
  - L2: Clean `.gitignore` ignoring build artifacts, ETL logs, and WebView2 data directories.
  - L3: Secure IPC response serialization with `req_id` allowlist validation.
  - L4: Panic poison recovery (`unwrap_or_else`) across audio stores.
  - L7: Unified device discovery using `DeviceManager::find_input_device`.
  - L8: Zero-copy `Arc<[u8]>` in-memory WAV storage for voice test jobs.
  - L9: Zero-allocation `TelemetryPayload` direct struct serialization.

## [0.6.0] - 2026-11-07

### Added
- Native Win32 Registry API (`RegOpenKeyExW`, `RegSetValueExW`, `RegDeleteValueW`) for autostart settings without `reg.exe` console flashing.
- Continuous capture in StandaloneCapture during countdown in Voice Test.
- Correct DSP pipeline ordering: EQ -> Compressor -> Leveler -> Limiter.
- Dedicated Ring C headphone monitoring with dynamic sample rate conversion.
- Build metadata stamping (`appVersion`, `buildTime`, `gitHash`) in initial state IPC response.

---

## [0.4.0-alpha] - 2026-11-07

> **Status:** `ALPHA 0.4.0: DSP v2 Studio Sound, 100% English UI, Security & WebView2 Hardening, System Warning Banners, 76/76 Rust PASS, 34/34 UI PASS, Hardware manual test ready (25 scenarios)`

### Added
- **DSP Engine v2 ("Suara Jernih & Tebal")**:
  - **ITU-R BS.1770 K-Weighted Auto Leveler**: Automatic speech leveling targeting Standard (−18 LUFS), Loud (−14 LUFS), or Quiet (−23 LUFS). Features strict VAD gating (gain adapts only when speech VAD $\ge 0.6$, freezes instantly when $\text{VAD} < 0.4$ to prevent noise pumping during pauses). Slew rates: +3 dB/s up, −8 dB/s down.
  - **Butterworth 2nd-Order HPF**: Clean low-frequency rumble attenuation (60..100 Hz per preset, $Q = 0.707$).
  - **4-Band Studio EQ v2**: Warmth peaking at 150 Hz ($Q = 0.9$), Body peaking at 300 Hz ($Q = 1.0$), Clarity peaking at 3.2 kHz ($Q = 1.0$), Air high-shelf at 10 kHz ($Q = 0.707$). RBJ biquad formulas with 0.25 dB/frame anti-zipper smoothing. Exact mathematical parity with TypeScript canvas stage ($\le 0.05\text{ dB}$).
  - **Smart Channel Downmixing**: EMA energy tracking automatically detects dead channels in stereo USB/XLR inputs ($>12\text{ dB}$ difference over 2 seconds) and switches to pure mono selection of the active channel, recovering full 6 dB loss without user configuration.
  - **Hardware Clip Detector**: Tracks digital saturation ($>20$ samples $\ge 0.999$) and reports `input_clip_count` in real-time telemetry.
  - **Soft Expander Gate**: Configurable max reduction per preset, 200 ms hold, 5 ms attack, 120 ms release.
  - **Real WAV Recording & Mic Test**: Records uncompressed 10-second raw dry and processed wet PCM16 WAV files to `%LOCALAPPDATA%\Sokara\recordings\` with exact BS.1770 integrated LUFS and SNR improvement calculations.
- **100% English UI Localization**:
  - Type-safe dictionary `src/i18n/en.ts` covering all titles, descriptions, tooltips, presets, and error states.
  - Automated `i18n.guard.test.ts` test verifying zero Indonesian words in user-facing code.
  - English dot number formatting (`fmt.ts`) with en-US standards (`1.3%`, `+2.5 dB`, `1,200 ms`).
  - English documentation: `README.md` in English with parallel `README.id.md` in Indonesian for Bos.
- **System Warning Banners**:
  - Proactive banner notifications below `TopBar` for `NO_SIGNAL` (silent > 3s), `INPUT_CLIPPING` (> 20 clipped samples), `CABLE_DEFAULT` (VB-Cable mistakenly set as default input), `FEEDBACK_WARNING` (same physical device as in/out), and `SAMPLE_RATE_MISMATCH`.
  - Actionable direct buttons ("Fix in Windows Sound", "Dismiss", etc.).
- **Interactive Setup Guide Sheet**:
  - Tabbed instructions for Discord (Voice & Video input device selection), OBS Studio (Mic/Aux setup), and Zoom / Google Meet.
- **Windows & Security Hardening**:
  - `panic = "unwind"` in root `Cargo.toml` release profile.
  - Non-blocking panic hook logging to disk (`sokara.log`) without freezing worker threads with modal dialogs; `--selftest-panic` CLI flag.
  - WebView2 hardening: drag-and-drop navigation disabled, external navigation locked to `http://sokara.localhost/`, new windows denied, zoom and browser hotkeys disabled.
  - Atomic settings save (`.tmp` + `sync_all` + `fs::rename`) with corrupted file backup (`settings.corrupt-<timestamp>.json`).
  - Native `ShellExecuteW` execution for external URLs and Windows Sound settings (`ms-settings:privacy-microphone`).

### Fixed
- **BUG-S24**: Missing `panic = "unwind"` in release profile.
- **BUG-S25**: Panic hook modal dialogs freezing audio engine threads.
- **BUG-S26**: 6 dB mono attenuation loss on stereo USB interfaces and missing clip detector.
- **BUG-S27**: Auto leveler noise pumping during pauses (resolved with VAD freeze).
- **BUG-S28**: Corrupted settings file crash (resolved with atomic rename and corrupt recovery).
- **BUG-S29**: Unrestricted WebView2 navigation and drag-drop file drop.
- **BUG-S30**: Canvas `SoundStage.tsx` TypeError `Cannot read properties of undefined (reading '0')` during telemetry transitions.
- **RBJ High Shelf Sign Parity**: Corrected sign error in TypeScript `eqCurve.ts` high shelf formula, restoring exact parity ($\le 0.05\text{ dB}$) with Rust `FourBandEq`.

---

## [0.3.0-alpha] - 2026-11-06

> **Status:** `ALPHA 0.3.0: UI Mewah Graphite & Amber, Panggung Suara Canvas interaktif, 69/69 test Rust pass, 29/29 test UI pass, U1–U22 resolved, hardware belum diuji`

### Added
- **Desain Studio "Graphite & Amber" (1000×680 Zero-Scroll)**:
  - Layout CSS Grid 2-kolom (`1fr 268px` dan baris `92px minmax(0, 1fr) 128px`).
  - Latar jendela `#0B0C0F` dengan highlight radial `#171A20`, aksen amber studio `#E9B872` & `#D98A3D`.
  - Tipografi sistem Windows ("Segoe UI Variable Display" & "Segoe UI Variable Text") dengan `tabular-nums` dan koma desimal Indonesia.
  - Komponen base: `PowerOrb` 60px dengan animasi status dan outer glow, `MacroSlider` dengan live 30 Hz pump, `Chip`, `Popover` daftar device, `Sheet` 360px dengan focus trap, dan `Toast` dengan dukungan aksi Urungkan (Undo).
- **Panggung Suara (Interactive Canvas SoundStage)**:
  - Dual spectrum visualizer: spektrum mic asli (abu-abu `#7C8594`) vs hasil olahan Sokara (gradien amber hangat).
  - Kurva respons frekuensi RBJ Biquad Parametric EQ 4-Band dihitung secara matematis presisi sama dengan Rust (`sokara-core/src/eq.rs`).
  - 4 titik kendali interaktif yang dapat diseret vertikal (Bass 100 Hz, Kehangatan 250 Hz, Kejelasan 3,2 kHz, Udara 8 kHz) dengan langkah 0,5 dB (Shift = 0,1 dB), tooltip numerik, double-click reset, mouse wheel, dan slider fokus tak terlihat untuk aksesibilitas (a11y).
  - Sinkronisasi instan dua arah antara titik Kehangatan 250 Hz di Panggung Suara dan slider Kehangatan di Kontrol Utama.
- **Backend FFT & Real-Time Spectrum Streaming (U4-T1)**:
  - Worker audio menyalin frame dry dan wet secara lock-free dan zero-allocation ke dua SPSC ring buffer 2048 sampel.
  - Thread telemetri menjalankan 1024-point Real FFT (`realfft`) dengan jendela Hann setiap 50 ms (hanya saat `viz_enabled`), memetakan energi ke 48 band logaritmik (50 Hz–16 kHz), melakukan temporal smoothing (attack 0,6, release 0,15), mengkuantisasi ke `u8`, dan mengirimkan `specIn` serta `specOut`.
  - Perintah `set_viz { enabled }` menghentikan beban komputasi FFT (0 FFT, 0 CPU) saat aplikasi diminimalkan atau tab tidak terlihat.
- **EQ Gain Smoothing Anti-Zipper (U14)**:
  - Transisi target gain pada `FourBandEq` dibatasi maksimal 0,25 dB per frame 480 sampel (10 ms), menghilangkan suara "kresek" / zipper noise saat EQ digeser live.
- **Kontrak IPC v3 & Tes Kontrak Dua Arah**:
  - Dukungan penuh `ParamKey` camelCase (`preampDb`, `denoiseMix`, `gateMode`, `eqBand`, `eqGainsDb`, `bypass`, `mute`).
  - Event `state` datar (`isEngineStatus()`) mencegah korupsi state UI.
  - Fixture JSON kontrak otomatis (`eq_curve.json`, `initial_state.json`, `status_idle.json`, dll.) menjamin paritas Rust backend dan TypeScript frontend.

### Fixed
- Menyelesaikan seluruh bug U1 s/d U22 dan B-T5 di `docs/BUGS.md`.
- Sesuai protokol U0-T5, kartu Uji Suara disembunyikan sampai pipeline buffer tap WAV riil siap.

---

## [0.2.x-alpha] - 2026-11-06

> **Status:** `ALPHA 0.2.x: build & unit test hijau; ada bug P0 terbuka; hardware belum diuji`

### Added
- **Zero-Server Native Desktop Architecture**: Embedded UI via `rust-embed` and native IPC with `wry` + `tao`. Zero open TCP listening ports.
- **Dedicated Control Thread (`sokara-control`)**: Non-blocking IPC command channel and 250 ms supervisor loop that tracks stream health, pushes state transitions to UI, and handles automatic reconnection without UI polling.
- **Clock Drift Stabilization**: Fixed drift correction direction (`1.0 - corr as f64`), preventing buffer divergence in $\pm 50\text{ ppm}$ clock skew scenarios.
- **Zero-Allocation Audio Processing Loop**: Preallocated planar buffers for Rubato resampler (`process_into_buffer`), verified with counting allocator (0 heap allocations during streaming).
- **DSP Panic Resilience**: `catch_unwind` isolation with automatic buffer zero-filling, pipeline reset, and panic budget enforcement.
- **Redesigned Compact UI (1000×680)**: 2-column layout without page scrolling, custom tokens via CSS variables, Windows system fonts, 100% `lucide-react` iconography, and complete removal of emoji icons.
- **Hardware Audit Tooling**: `sokara-cli verify` command measuring Warmth Index delta, SNR gain, and limiter clamp overshoot on reference audio samples.
- **Quality Gate System**: Automated honesty checks via `scripts/bundle-guard.mjs` and master pipeline via `scripts/check-all.ps1`.
- **Hardware Testing Guide for Bos Aldy**: Actionable checklist in `docs/HUMAN_TODO.md`.

### Status & Reopened Bugs
- N12 (Mic test) dan B-T5 (Event devices) dibuka ulang (status `REOPENED`).
- Pendaftaran bug U1 s/d U22 dari master plan `PLAN_UI_MEWAH_DAN_BUG.md`.
- Status resmi diturunkan ke Alpha hingga pengujian hardware H1–H18 selesai.
- Removed `unsafe impl Send for AudioEngine` by confining engine creation and ownership strictly to the control thread.
- Fixed window DPI scaling bug by normalizing physical pixel sizes to logical coordinates and clamping bounds.
- Resolved preset parameter override desynchronization on startup (`get_initial_state`).
- Removed unused and deprecated components (safely archived to `old usang/ui_components_lama/`).

### Removed
- Removed "Hear Myself" / monitor feature for v0.2 to ensure stability and prevent audio feedback loops.
- Removed local HTTP server (`TcpListener`) and CORS headers.
