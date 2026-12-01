# Sokara Audio Hub (Panduan Bahasa Indonesia)

Aplikasi desktop real-time pembersih derau (noise suppression) dan pengolah vokal mikrofon untuk Windows x64 berbasis Rust.

- **Unduhan rilis terbaru:** [Halaman GitHub Releases](https://github.com/Aldygharaz/SokaraAudioHub/releases/latest)
- **English documentation:** [`README.md`](README.md)

---

## Fitur Utama

- **Aplikasi desktop mandiri (`SokaraAudioHub.exe`):** antarmuka native `eframe` / `egui` (akselerasi OpenGL) dikompilasi dengan `+crt-static` (~8,88 MB), langsung berjalan tanpa perlu memasang WebView2 atau Visual C++ Redistributable terpisah.
- **Pipeline DSP lokal offline (`sokara-core`):**
  - DC Blocker (~30 Hz) dan High-Pass Filter Butterworth orde ke-2 (`60–100 Hz` per preset)
  - Pengurang dengung listrik / Hum removal (`Off`, `Auto`, `50 Hz`, `60 Hz`)
  - Preamp gain (`-12` s.d. `+24 dB`) dengan soft-knee tanh guard
  - Peredam derau neural RNNoise (`nnnoiseless`) dengan dry/wet mix selaras fase
  - Gate/expander berbasis VAD, 4-band Parametric EQ, Voice Match EQ, de-esser, de-reverb, auto leveler (ITU-R BS.1770), compressor, dan lookahead limiter
- **7 preset vokal + Bypass:** `Natural`, `Clear`, `Hangat`, `Streaming`, `Podcast`, `Meeting`, `Berisik`, `Bypass`.
- **Voice Test & Listen Monitor:** rekam suara singkat untuk membandingkan **Original** vs **With Sokara**, deteksi awal jika sinyal mic mentah sudah kotor sebelum masuk Sokara (`Mic is noisy before Sokara`), serta monitor ke headset (`Ctrl+L`) dengan proteksi anti-feedback terhadap VB-Cable.
- **Integrasi Windows:** kontrol system tray, opsi *Close to tray*, *Start with Windows*, *Mute shortcut* global, panel **Diagnostics** (latency, drift, underrun), serta opsi pemasangan ke `%LOCALAPPDATA%\Programs\Sokara Audio Hub\`.
- **Stabilitas aliran audio (`sokara-audio`):** lock-free SPSC ring buffer (`rtrb`), kompensasi clock drift PI, dan guard pemangkasan latensi setelah lag sistem.

---

## Cara Unduh & Pakai (Windows 10 / 11 x64)

### 1. Pasang VB-Audio Virtual Cable (sekali di awal)
Sokara mengirim hasil suara yang sudah bersih ke kabel mikrofon virtual agar bisa dipilih di Discord, OBS, maupun Zoom.
- Unduh dan pasang **VB-Audio Virtual Cable** dari situs resminya: [https://vb-audio.com/Cable/](https://vb-audio.com/Cable/)
- Restart Windows bila diminta setelah instalasi driver.

### 2. Unduh & Jalankan Sokara
1. Buka halaman [**Releases**](https://github.com/Aldygharaz/SokaraAudioHub/releases/latest) dan unduh `SokaraAudioHub-v0.16.0-win64-portable.zip` (atau langsung `SokaraAudioHub.exe`).
2. Ekstrak file ZIP lalu jalankan `SokaraAudioHub.exe`.
3. Pilih mikrofon fisik pada **Input**, pastikan **Output** mengarah ke `CABLE Input (VB-Audio Virtual Cable)`, lalu klik tombol daya untuk mulai.
4. Gunakan **Voice test** untuk mendengar perbandingan **Original** vs **With Sokara**.

> **Catatan:** Jika Voice Test memunculkan peringatan `Mic is noisy before Sokara`, periksa setelan **Audio enhancements** / **Voice clarity**, volume mikrofon, dan **Microphone Boost** (`0 dB`) pada Sound settings Windows, lalu klik kanan ikon Sokara di tray → **Quit** dan buka ulang aplikasi agar stream mikrofon mengambil setelan terbaru.

### 3. Atur di Discord / OBS / Zoom
- **Discord:** `User Settings > Voice & Video` → Input Device: `CABLE Output (VB-Audio Virtual Cable)`. Matikan noise suppression (Krisp) dan Automatic gain control agar pemrosesan tidak bertumpuk.
- **OBS Studio:** Tambah sumber `Audio Input Capture` → Device: `CABLE Output (VB-Audio Virtual Cable)`. Biarkan filter mic OBS mati.
- **Zoom:** `Settings > Audio` → Microphone: `CABLE Output (VB-Audio Virtual Cable)`. Atur peredam bising ke `Low` dan matikan `Automatically adjust volume`.

---

## Build dari Source

Membutuhkan Rust toolchain (`stable`, target `x86_64-pc-windows-msvc`).

```powershell
# Jalankan pengecekan format, clippy, dan unit test workspace
# (SOKARA_SKIP_VOICE_FILES=1 melewati fixture rekaman privat lokal)
$env:SOKARA_SKIP_VOICE_FILES = "1"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1

# Build executable release
cargo build --release -p sokara-app
# Output: target\release\SokaraAudioHub.exe

# Atau buat paket ZIP portabel + SHA256SUMS.txt di folder release\
powershell -ExecutionPolicy Bypass -File scripts\package-release.ps1
```

## Lisensi

Proyek ini dirilis dengan [Lisensi MIT](LICENSE). Lihat [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) untuk daftar lisensi pustaka pihak ketiga dan catatan VB-Audio Virtual Cable.
