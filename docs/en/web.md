# Multi-Platform Architecture and Native CLI

<p align="left">
  <a href="../web.md">简体中文</a> · <strong>English</strong>
</p>

**Web deployment: <https://purivox.wwchun.top/>**

Purivox replaces the legacy dual Python/PySide6 desktop and Pyodide/Vite web implementations with a single **Native Shell (NSH)** application backed by one pure-**Rust DSP engine (`crates/purivox-dsp`)**, targeting Desktop (Linux, macOS, Windows), Web, and a standalone native CLI (`crates/purivox-cli`). Every target executes the exact same Rust signal-processing pipeline with zero duplicate implementations.

## Platform Matrix

| Target | Build Command | Shell & Rendering | Memory Model | URL Fetching (`yt-dlp`) | Synchronized A/B Preview |
|---|---|---|---|---|---|
| **Linux Desktop** | `nsh package --target linux` (`.deb` / `.rpm` / `AppImage`) | Native GTK 4 window, custom title bar, native menus | `memmap2` temp file + `madvise` page release | Supported (browser cookies & keyring) | Lock-free `cpal` zero-latency switching |
| **macOS Desktop** | `nsh package --target macos` (arm64 / x86_64) | Native AppKit window, custom title bar, system menu bar | `memmap2` temp file + `madvise` page release | Supported (browser cookies) | Lock-free `cpal` zero-latency switching |
| **Windows Desktop** | `nsh package --target windows` | Native Win32/WinUI window, custom title bar | `memmap2` temp file mapping | Supported (browser cookies) | Lock-free `cpal` zero-latency switching |
| **Web Target** | `nsh package --target web` | NSH Web runtime (static client-side site, zero uploads) | Direct `wasm32` heap allocation | N/A (no local subprocesses in browser) | Browser audio output |
| **Native CLI** | `cargo build --release -p purivox-cli` | Standalone `purivox` binary (zero GUI deps) | `memmap2` temp file + `madvise` page release | Supported (`purivox fetch`) | N/A |

## Unified Topology

```mermaid
flowchart TD
    tsx["NSH TSX Application<br/>App.tsx + src/{app,features,shared,ui}"] --> ffi["ext/purivox-native<br/>#[native_module('purivox-native')]"]
    ffi --> dsp["crates/purivox-dsp<br/>Pure Rust Core Engine"]
    cli["crates/purivox-cli<br/>Standalone Native CLI (purivox)"] --> dsp
    tsx -.-> desktop["Desktop Targets<br/>Linux · macOS · Windows"]
    tsx -.-> web["Web Target<br/>Client-Side Static Deployment"]
```

- **Single UI Codebase**: `App.tsx` and `src/` (design tokens, responsive breakpoints at `480×520pt` min, `860pt` sidebar collapse, `1024pt` 2-pane studio, and 5 bundled locales) compile cleanly for both Desktop and Web.
- **Typed Native Contract**: `ext/purivox-native` derives `JsObject` and `PropEnum` to auto-generate `.nsh/types/purivox-native.d.ts`, guaranteeing compile-time parity between TypeScript and Rust.
- **Engine-Thread Isolation**: All DSP, I/O, and subprocess work executes in `nsh_core::blocking(...)` (with Rayon block parallelism inside), streaming progress back to the engine thread over an unbounded channel.

## Web Target Adaptations

The Web target (`wasm32-unknown-unknown`) runs 100% locally in the browser with no server-side processing:

1. **Direct Heap Buffers**: Because `wasm32` has no host OS page cache for file-backed mappings, `crates/purivox-dsp/src/shared/audio/io.rs` allocates planar `Vec<f32>` buffers directly on the heap under `target_arch = "wasm32"` to avoid double copies.
2. **Memory & Long-Recording Guidance**: Due to browser tab memory caps, multi-hour full-concert takes are best processed with the Desktop app or native CLI, where `memmap2` paging and multi-core Rayon threads apply.
3. **Capability Scope**: External subprocess fetching (`yt-dlp`) is desktop/CLI-only; core reference cancellation, source matching, timeline editing, and waveform preview run identically on Web.

## Standalone Native CLI (`purivox-cli`)

`crates/purivox-cli` links `crates/purivox-dsp` directly (`clap` + `ctrlc`) with zero GUI runtime dependencies — ideal for batch pipelines, scripting, CI smoke checks, and DSP regression evaluation:

```bash
# Reference cancellation (single/multi-source, dual tracks, stacked mode)
purivox mr <stage> <source>... <out.wav> [--strength 75] [--sigma auto|1|3|8|16] [--align|--no-align] [--stack] [--tracks vocal|backing|both] [--lang en_us]

# YouTube / YouTube Music fetching & local cache
purivox fetch <url-or-query> [--music] [--limit 10] [--pick N] [--cookies-browser <browser>] [--out <dir>]
purivox fetch --list

# End-to-end pipeline self-test
purivox --selftest

# Synthetic cancellation evaluation & phase-by-phase performance benchmark
purivox eval
purivox bench
```

CLI exit codes:
- `0`: Success.
- `2`: Validation or input error (missing file, output overwrites input, out-of-range parameter, zero matches across multiple sources).
- `130`: Cooperative cancellation via `SIGINT` (`Ctrl+C`).
- `1`: Unexpected runtime error.

## Local Build & Packaging

```bash
# Run desktop app in development
nsh run

# Platform-backed visual / screenshot tests
nsh test App.tsx --target linux
nsh test App.tsx --target web --browser /usr/bin/google-chrome-stable

# Package desktop & web targets
nsh package --target linux --format deb        # also rpm, appimage
nsh package --target macos
nsh package --target windows
nsh package --target web

# Build release standalone CLI
cargo build --release -p purivox-cli
```
