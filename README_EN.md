# Purivox

<p align="left">
  <a href="README.md">简体中文</a> · <strong>English</strong>
</p>

**[▶ Use it in your browser](https://purivox.wwchun.top/)** (NSH Web build, 100% local processing, audio never leaves your device)

Purivox is a reference-guided vocal isolation and backing cancellation studio for stage and live recordings. Built with **Native Shell (NSH)** and a native **Rust DSP engine** (`purivox-dsp`), it ships as a native desktop application (Linux, macOS, Windows), a client-side Web build, and a standalone native CLI (`purivox`). The workflow is unified: provide a **stage / live recording** and one or more **song sources** played during it, and export the **live vocal** and/or reconstructed **backing**.

> **Terminology**: **Backing** is whatever portion of the song source the stage playback actually carried (including source vocals), not the song's studio instrumental (*accompaniment*). When exported, the backing track is rendered from the song source through the estimated stage transfer so it retains studio clarity rather than capture noise.

- **Single Source**: Automatically aligns and cancels the song. When the source and recording have comparable durations (within 1.0 s), the whole-file path applies global tempo and clock-drift correction over the full length; when the source covers only a portion, cancellation runs on the matched segment.
- **Cuts and Insertions**: Matches each continuous section separately, recovering alignment after stalls, cuts, or dancebreaks. Unmatched intervals keep the original live audio intact.
- **Multiple Sources**: Locates every candidate song inside a long take and renders each matched segment independently. Input file order does not affect matching.
- **Stacked Cancellation**: With *Cancel every source* enabled, overlapping sources over the same stretch are cancelled layer by layer instead of keeping only the highest-scoring one — designed for stages playing multiple backing tracks simultaneously. Unmatched sources are reported without blocking the rest.

Reference cancellation removes only playback components explainable by the reference audio, preserving live vocals, stage speech, audience reactions, and venue ambience. Cancellation depth depends on reference accuracy; severe clipping, heavy venue reverberation, differing arrangements, or mismatched song versions will reduce quality.

For blind two-track separation without reference audio, use dedicated neural tools such as [Ultimate Vocal Remover](https://github.com/Anjok07/ultimatevocalremovergui). Purivox focuses on coherent reference cancellation.

## Key Features

- **Native Multi-Platform UI (NSH)**: Built on Native Shell (NSH) with a Shadcn-inspired semantic design system (`DESIGN.md`), featuring light/dark/system themes, custom title bar, native application menus, and an adaptive single-/two-pane studio layout.
- **Native Rust DSP Engine**: `crates/purivox-dsp` implements the complete pipeline in pure Rust (Symphonia decoding, Rubato sinc resampling, RealFFT, WSOLA pitch-preserving time stretch, Rayon block-parallel coherent cancellation), shared 100% across desktop, web, and CLI.
- **Zero-Latency Synchronized A/B/Original Preview**: Lock-free multi-track `cpal` audio player switches instantaneously between **Live vocal**, **Backing**, and **Original stage** at the exact same sample frame.
- **Visual Waveform & Interactive Timeline**: Displays the stage waveform envelope with overlaid clip blocks (full song, fragment, unmatched, manual), click-to-seek, inline range editing, clip toggles, and manual segment insertion.
- **Memory-Efficient Streaming**: Processes long recordings in `BLOCK_FRAMES` (262,144-frame) chunks backed by memory-mapped temporary files (`memmap2` + `madvise`), with cooperative cancellation and atomic WAV output.
- **Format Integrity**: Exports PCM WAV at the recording's native sample rate and format-appropriate bit depth (16-bit for 8/16-bit PCM inputs; 24-bit for 24/32-bit PCM, float, or lossy inputs) with zero artificial upsampling.
- **5 Bundled Locales**: Instant runtime switching across Simplified Chinese, Traditional Chinese, English, Japanese, and Korean, updating the UI and native menus simultaneously.
- **URL & Search Audio Fetching**: Built-in `yt-dlp` wrapper for YouTube and YouTube Music links/searches, browser cookie authentication, and local video-ID deduplicated caching; plus `wrapper-lite` integration for lossless Apple Music (ALAC) search and downloads using a securely stored `media-user-token`.
- **Keyboard-First Workflow**: Single command registry with window-level shortcuts and full keyboard accessibility.

## Performance Architecture

`crates/purivox-dsp` replaces the legacy Python/NumPy/SciPy pipeline with native Rust:

- **Block Parallelism**: Rayon parallelises ~45 s cancellation blocks (with ≥2 s cos²/sin² overlap-add) off the NSH engine thread.
- **Low Memory Footprint**: Desktop targets map intermediate PCM buffers via `memmap2` and proactively release inactive pages (`MADV_DONTNEED`), eliminating Python/Qt runtime overhead.
- **Tuned Numerical Kernels**: Unrolled 2×2 and 3×3 Hermitian `LDL^H` solvers, O(N) spectral smoothing, and 8192-phase Lanczos-3 drift warping.

### Measured Performance & Regression Metrics (Rust `purivox-dsp` vs Legacy Python)

On a 180 s 44.1 kHz stereo synthetic benchmark (`sigma=3, strength=75, align=true`, reproducible locally via `purivox bench`):

| Phase | Rust (`purivox bench`) | Legacy Python (NumPy/SciPy) | Speedup |
|---|---:|---:|---:|
| Core cancellation (`processing`) | **2.129 s** | 4.864 s | **2.28×** |
| Output statistics (`analyzing_output`) | **0.002 s** | 0.009 s | **4.50×** |
| End-to-end total (`TOTAL`) | **3.511 s** | 6.028 s | **1.72×** (**>20×** vs legacy Pyodide/WASM) |

Synthetic regression evaluation (`purivox eval`, `strength=100%, sigma=3`): `phase_correlated_stereo` **22.18 dB** depth (parity with Python baseline), `room_25ms` **13.82 dB** (vs 12.68 dB), `room_250ms` **7.96 dB** (vs 6.30 dB), and `unrelated_reference` **0.999996** preserved. Synthetic metrics serve as regression evidence only; real-world quality should be evaluated on live recordings.

## Installation

### Web Build

Use Purivox directly in your browser at [purivox.wwchun.top](https://purivox.wwchun.top/) with zero server uploads. See [Multi-Platform & Native CLI](docs/en/web.md) for details.

### Desktop Packages & Standalone CLI

Download prebuilt releases (with `SHA256SUMS`) from the [GitHub Releases page](https://github.com/ChouChiu/Purivox/releases/latest):

- **Linux**: `.deb`, `.rpm`, or `AppImage`
- **macOS**: Apple Silicon / Intel app bundles
- **Windows**: Desktop installer / binary
- **Standalone CLI**: Native `purivox` binaries for each platform

On macOS, if Gatekeeper warns about an unsigned app on first launch, right-click `Purivox.app` in Finder and choose **Open**.

### Running from Source

Requires **Rust** (Edition 2024 toolchain), **Bun**, and the **Native Shell CLI (`nsh` 0.9.0+)**. For URL fetching, `yt-dlp` (and optionally `ffmpeg`) should be on `PATH`.

```bash
# Install frontend tooling (Biome)
bun install --frozen-lockfile

# Launch the native NSH desktop app
nsh run

# Build and run the native Rust CLI
cargo run --release -p purivox-cli -- --help
```

## Desktop Usage

### Vocal Isolation Studio

1. On **Home** or in the **Vocal Isolation** inspector rail, drop or browse for a **stage / live recording** (`Mod+O`), then add the **song sources** played in it (`Mod+Shift+O` or **Add folder**).
2. For a single song, click **Isolate vocals** (`Mod+Enter`) directly. For multi-song takes, edits, or interludes, click **Find songs** (`F5`) first to inspect the visual waveform and segment list.
3. Click any clip on the waveform bar to seek, uncheck rows to skip them, edit stage/source time ranges inline, or click **+ Add segment** for manual placements. Unmatched gaps preserve the original live recording.
4. Choose to export **Live vocal**, **Backing**, or **Both**, adjust cancellation strength (default 75%), or toggle **Cancel every source** for stacked backing tracks.
5. Play the result in the docked **Preview** deck (`Mod+P`), switch instantaneously between **Live vocal**, **Backing**, and **Original stage** (`Mod+Shift+A`), and inspect sample rate, bit depth, peak, and RMS in the telemetry strip.

### Keyboard Shortcuts

| Action | Shortcut |
|---|---|
| Open stage recording… | `Mod+O` (`Cmd` on macOS, `Ctrl` on Linux/Windows) |
| Add song sources… | `Mod+Shift+O` |
| Fetch audio… | `Mod+D` |
| Find songs | `F5` |
| Isolate vocals | `Mod+Enter` |
| Cancel running job / close overlay | `Esc` |
| Play / Pause preview | `Mod+P` |
| Cycle A/B/Original preview track | `Mod+Shift+A` |
| Toggle sidebar | `Mod+\` |
| Switch Home / Studio / Settings | `Mod+1` / `Mod+2` / `Mod+3` |
| Open Settings | `Mod+,` |

### Fetching Reference Audio

Click **Fetch…** (`Mod+D`) from the stage row or sources toolbar:

1. Paste a YouTube or YouTube Music URL, or search YouTube videos / YouTube Music songs by keyword.
2. Downloaded tracks appear in the **Downloaded** tab with live filtering; repeated video IDs reuse the local cache automatically.
3. Watch URLs carrying a playlist parameter fetch only the single video (`noplaylist`).
4. For links requiring a signed-in session (members-only, age-gated, or bot checks), pick a browser under **Settings → Browser cookies** (and keyring backend on Linux).

When `ffmpeg` is available, fetched audio is extracted to WAV; otherwise the original container is kept and decoded natively by Symphonia.

## Command-Line Usage (`purivox`)

The standalone CLI lives in `crates/purivox-cli`. When running from source, replace `purivox` with `cargo run --release -p purivox-cli --`.

### Help, Version & Self-Test

```bash
purivox --version
purivox --help
purivox mr --help
purivox --selftest
```

### Reference Cancellation (`mr`)

```bash
# Single source
purivox mr "stage.wav" "source.wav" "output_vocal.wav"

# Multiple sources, custom parameters, both tracks
purivox mr "concert.m4a" "song_a.flac" "song_b.flac" "output_vocal.wav" \
  --strength 75 --sigma 8 --align --tracks both --lang en_us
```

| Option | Values | Description |
|---|---|---|
| `--strength` | `0`–`100` | Cancellation strength (default: `75`) |
| `--sigma` | `1`, `3`, `8`, `16` | Smoothing window in seconds (default: `1`; GUI uses `1`) |
| `--align` / `--no-align` | Flag | Automatic alignment and drift correction (default: enabled) |
| `--stack` / `--no-stack` | Flag | Cancel every overlapping source layer by layer (default: off) |
| `--tracks` | `vocal`, `backing`, `both` | Tracks to export (default: `vocal`) |
| `--lang` | `zh_cn`, `zh_tw`, `en_us`, `ja_jp`, `ko_kr` | Console progress language |

### Audio Fetching (`fetch`)

```bash
purivox fetch "https://www.youtube.com/watch?v=..."   # Direct download
purivox fetch "query" --limit 5                        # Search YouTube videos
purivox fetch "song artist" --music                    # Search YouTube Music songs
purivox fetch "query" --pick 2                         # Download candidate #2
purivox fetch --list                                   # List cached downloads
```

On success, the absolute file path is printed to stdout for piping into `purivox mr`.

### Evaluation & Benchmarks (`eval` / `bench`)

```bash
purivox eval    # Synthetic cancellation depth & engine-selection regression suite
purivox bench   # Phase-by-phase wall-time & peak RSS benchmark
```

## Input / Output Specifications

- **Format Support**: Native Rust Symphonia decoding supports WAV, FLAC, MP3, AAC/M4A, OGG/Vorbis, Opus, AIFF, and WebM out of the box.
- **Sample Rate & Bit Depth**: Processing runs at the recording's native sample rate. Output WAV files preserve that rate with 16-bit PCM for 8/16-bit inputs and 24-bit PCM for 24/32-bit, float, or lossy inputs.
- **File Safety**: Output paths cannot overwrite input files. Writes use same-directory temp files followed by atomic replacement.
- **Cooperative Cancellation**: CLI handles `Ctrl+C` (exit code `130`); the desktop/web app cancels cooperatively via `JobHandle.cancel()`.

## Technical Documentation

Architecture, DSP algorithms, and contributor guidelines live in [docs/en/](docs/en/README.md):

- [Architecture and Data Flow](docs/en/architecture.md)
- [Reference Cancellation](docs/en/reference-removal.md)
- [Source Matching, the Timeline, and Segmented Rendering](docs/en/matching.md)
- [Multi-Platform Architecture and Native CLI](docs/en/web.md)
- [Contributing](docs/en/CONTRIBUTING.md)
- [Design System & UX Specification (DESIGN.md)](DESIGN.md)

## License and Acknowledgements

- [Vocal-Extractor](https://github.com/IamYei/Vocal-Extractor): Conceptual inspiration for frequency-domain vocal cancellation.
- [Ultimate Vocal Remover GUI](https://github.com/Anjok07/ultimatevocalremovergui): Benchmark tool for reference-free neural separation.

Purivox is licensed under [AGPL-3.0-or-later](LICENSE).
