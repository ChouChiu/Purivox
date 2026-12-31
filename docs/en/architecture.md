# Architecture and Data Flow

<p align="left">
  <a href="../architecture.md">简体中文</a> · <strong>English</strong>
</p>

## Design Goals

Purivox strictly separates its interactive shells from its signal-processing core:

- **Pure Rust Core Engine (`crates/purivox-dsp`)**: Zero UI or NSH dependencies. Implements audio decoding, resampling, tempo estimation, fingerprint matching, timeline editing, dual-engine reference cancellation, download caching, and synchronized multi-track playback.
- **Thin FFI Bridge (`ext/purivox-native`)**: Exposes the core engine to NSH via `#[native_module("purivox-native")]` with auto-generated TypeScript declarations (`.nsh/types/purivox-native.d.ts`).
- **Standalone Native CLI (`crates/purivox-cli`)**: Links `purivox-dsp` directly with zero GUI runtime dependencies for batch processing, self-testing, evaluation, and benchmarking.
- **NSH Multi-Platform UI (`src/` + `App.tsx`)**: Built with Native Shell (NSH) and an app-owned Shadcn-style component library (`src/ui/`), targeting Linux, macOS, Windows, and Web from a single TSX codebase.

## Layered Architecture

```text
App.tsx                         Entry: <Window id="main">, ErrorBoundary, ToastStack
src/app/                        Shell: AppShell, native AppMenu, window shortcuts, navigation
src/features/                   Feature packages (no cross-feature imports; no direct nsh/base)
├── home/                       Studio launchpad (brand mark, drop/pick stage, 3-step guide)
├── reference-removal/          Vocal Isolation Studio (InputsPanel, ParamsPanel, StatusBar,
│                               TimelineInspector, PreviewDeck, TelemetryStrip, studioStore)
└── settings/                   Settings (language, appearance, cookies, log level, updates)
src/shared/                     Shared layer: app signals/storage, command registry, 5-locale i18n,
                                formatters, native.ts wrapper, DownloadDialog
src/ui/                         Shadcn-style semantic primitives wrapping nsh/base + motion tokens

ext/purivox-native/             NSH native module (standalone Cargo workspace -> purivox-dsp)
crates/purivox-dsp/             Pure Rust DSP & domain engine (shared / reference_removal / fetch_audio / playback)
crates/purivox-cli/             Standalone native CLI binary (`purivox`)
```

Dependencies flow strictly downward:

```mermaid
flowchart LR
    entry["App.tsx"] --> app["src/app"]
    app --> features["src/features/*"]
    app --> shared["src/shared"]
    features --> shared
    features --> ui["src/ui"]
    shared --> ui
    ui --> nsh["nsh / nsh/base"]
    shared --> native["ext/purivox-native"]
    native --> dsp["crates/purivox-dsp"]
    cli["crates/purivox-cli"] --> dsp
```

### Architecture Enforcement Gates

Frontend boundaries are statically verified by `scripts/check-architecture.mjs` (`bun run arch`):

- `src/ui/` imports only `nsh`, `nsh/base`, and sibling `src/ui/` files — never `shared`, `features/*`, `app`, or `App.tsx`.
- `src/shared/` may import `src/ui/` and `purivox-native`, never `features/*`, `app`, or `App.tsx`.
- `src/features/<name>/` never imports another feature, `app`, `App.tsx`, or `nsh/base` directly (all interactive controls must come from `src/ui/`).
- `src/app/` never imports `App.tsx`.

On the Rust side, root `Cargo.toml` isolates `members = ["crates/purivox-dsp", "crates/purivox-cli"]` and excludes `ext/purivox-native` and `.nsh`. `purivox-dsp` carries zero `nsh-*` dependencies so `cargo test --workspace` and `purivox-cli` build cleanly without an NSH runtime, while `ext/purivox-native` keeps its own `[workspace]` so `.nsh/rust/` never collides with the root workspace.

## Concurrency & Execution Model

The NSH engine thread handles UI events and rendering and must never run blocking CPU or disk I/O work.

```mermaid
flowchart LR
    ui["NSH UI / studioStore"] -->|invoke| native["ext/purivox-native"]
    native -->|nsh_core::blocking| pool["Worker Thread + Rayon Pool"]
    pool -->|executes| pipeline["crates/purivox-dsp"]
    pool -->|unbounded_channel| bridge["Engine-Thread Async Task"]
    bridge -->|ProgressEvent| ui
    ui -->|JobHandle.cancel| token["CancellationToken (AtomicBool)"]
    token -.-> pipeline
```

1. **Off-Thread Execution**: `ext/purivox-native` runs all probing, matching, rendering, downloading, and waveform peak computation inside `nsh_core::blocking(...)`, where DSP blocks fan out across CPU cores via Rayon.
2. **Structured Progress**: Worker threads emit untranslated `ProgressEvent { value, key, values }` tuples over `tokio::sync::mpsc::unbounded_channel` to an engine-thread task that updates JS callbacks/signals.
3. **Cooperative Cancellation**: `CancellationToken` wraps `Arc<AtomicBool>`. The UI cancels via `JobHandle.cancel()` (`Esc` or Cancel button); the CLI flips the same token on `SIGINT` (`ctrlc`). All heavy loops (decode, resample, match, stretch, cancel, write) poll it regularly.
4. **Persistent Studio Mount**: `StudioPage` remains mounted and hidden when navigating to Home or Settings so running jobs and active A/B audio previews are never interrupted.

## Audio Data & Memory Management

Core audio buffers live in `crates/purivox-dsp/src/shared/audio/io.rs` as planar `f32` (`[channels][frames]`) `AudioData`:

- **Native Decoding**: Pure-Rust `symphonia` decodes WAV, FLAC, MP3, AAC/M4A, OGG/Vorbis, Opus, AIFF, and WebM with exact frame-range seeking (`read_audio_range`).
- **Chunked Streaming**: Decoding, statistics, copying, and writing stream in `BLOCK_FRAMES = 262 144`-frame blocks.
- **High-Precision Resampling**: `audio/resample.rs` uses `rubato` for chunked sinc resampling (`ResampleStream` and `conform_rate`).
- **Memory Mapping & Page Release**: On desktop targets, large intermediate buffers map temporary files via `memmap2` and release inactive pages via `madvise(MADV_DONTNEED)`. On `wasm32`, buffers allocate directly on the heap to avoid virtual-filesystem double copies.
- **Atomic WAV Output**: `hound` writes to a same-directory temporary file and commits via atomic replacement, preventing partial or corrupted outputs on cancellation.

## Zero-Latency Synchronized A/B/Original Preview

`crates/purivox-dsp/src/playback/player.rs` implements a lock-free multi-track `cpal` audio player exposed as `AudioPlayer`:

- Holds **Original stage**, **Live vocal**, and **Backing** tracks concurrently on a shared sample-frame playhead.
- Calling `setActiveTrack(slot)` switches the active read buffer inside the audio callback for instantaneous, sample-accurate A/B/Original comparison.
- Playback position drives the live playhead cursor on `TimelineInspector`.

## One Pipeline, Two Engines

`crates/purivox-dsp/src/reference_removal/engine.rs:run_isolation_job` runs `analyze_stage` first and selects the execution engine by duration geometry:

```mermaid
flowchart TB
    input["Stage/Live Recording + One or More Song Sources"] --> match["Source Matching<br/>analyze_stage"]
    match --> choice{"Duration Geometry Rule"}
    choice -->|Single source, Δduration ≤ 1.0s (unedited)| whole["Whole-File Engine<br/>run_reference_job"]
    choice -->|Multi-source, partial match, or edited timeline| stage["Segmented Engine<br/>render_stage_job"]
    whole --> out["PCM WAV Export<br/>Preserves native rate & bit depth"]
    stage --> out
```

- **Whole-File Engine (`run_reference_job`)**: Stereo upmix → resample source to stage rate → global tempo search & WSOLA stretch → coarse alignment & 16 kHz drift tracking → Lanczos-3 warp → Rayon block-parallel coherent cancellation (adaptive 46 ms / 93 ms window, mid/side masking, -1 dBFS peak ceiling) → stats & atomic WAV write.
- **Segmented Engine (`render_stage_job`)**: Copy stage audio to output buffer → for each enabled clip, read & resample source slice → tempo stretch → narrowband-gated drift alignment → coherent cancellation → 50 ms cosine crossfade blend (or sequential residual subtraction + backing sum when `stack` is enabled) → atomic WAV write. Unmatched gaps remain untouched.
- **Format Preservation**: Output WAV files strictly match the stage recording's sample rate; 8/16-bit PCM exports as 16-bit WAV, while 24/32-bit PCM, float, and lossy inputs export as 24-bit WAV with zero artificial upsampling.

## Responsive Layout & Design System

Visual presentation and interaction rules are specified in [DESIGN.md](../../DESIGN.md) and `theme.json`:

- **Semantic Tokens**: Zero hardcoded hex/RGBA colors or arbitrary pixel literals in UI code; all colors and radii come from `theme.json` and the 4 pt spacing scale.
- **Adaptive Breakpoints**:
  - Minimum desktop window: `480 × 520pt`.
  - Sidebar collapses from `216pt` to a `56pt` icon rail below `860pt` (or manually via `Mod+\`).
  - Studio splits into two panes (`340pt` left inspector + flexible right canvas) at `>= 1024pt` and stacks vertically below `1024pt`.
  - Narrow viewports (`< 620pt`) stack the Home 3-step strip and compact panels vertically.
- **Unified Commands & Native Menu**: `src/shared/commands.ts` is the single source of truth, bound once in `src/app/shortcuts.ts` and mirrored reactively in `src/app/AppMenu.ts`.

## Localization, Settings & Error Boundaries

- **5 Bundled Locales**: `src/shared/i18n/` bundles `zh_cn`, `zh_tw`, `en_us`, `ja_jp`, and `ko_kr` as static TypeScript catalogues with zero runtime fetch drift (`zh_tw` follows Taiwanese technical terminology).
- **Persistence**: `src/shared/store.ts` persists language, appearance, log level, browser cookie settings, and update check preferences via NSH Storage.
- **Error Handling & Exit Codes**: `crates/purivox-dsp/src/error.rs` separates validation/missing-file errors (CLI exit `2`), cooperative cancellation (exit `130`), and unexpected runtime errors (exit `1`). The NSH UI surfaces errors cleanly via `ErrorBoundary`, `Toast`, and inline field validation.
