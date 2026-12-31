# Purivox Technical Documentation

<p align="left">
  <a href="../README.md">简体中文</a> · <strong>English</strong>
</p>

This directory contains technical specifications, native Rust DSP algorithms, multi-platform deployment architecture, and contributor guidelines for Purivox. For end-user installation and usage, see the [project README](../../README_EN.md); for the UI design system and motion specification, see [DESIGN.md](../../DESIGN.md).

## Documentation Index

| Document | Key Topics |
|---|---|
| [Architecture and Data Flow](architecture.md) | NSH + Rust layering, engine-thread & Rayon concurrency, memory mapping, synchronized A/B playback, and responsive layout |
| [Reference Cancellation](reference-removal.md) | Global tempo and time alignment, complex transfer estimation, residual masking, and backing track reconstruction |
| [Source Matching, the Timeline, and Segmented Rendering](matching.md) | Multi-source log-flux features, candidate clustering, timeline editing model, and segmented rendering pipeline |
| [Multi-Platform Architecture and Native CLI](web.md) | NSH Desktop (Linux / macOS / Windows), Web target constraints, and the standalone Rust CLI (`purivox`) |
| [Contributing](CONTRIBUTING.md) | Rust + Bun + NSH setup, code & i18n conventions, verification gates, CI/CD, and release procedures |

## Reading Guide

- **System Architecture and Concurrency**: Read [Architecture and Data Flow](architecture.md) to see how the NSH UI, `ext/purivox-native` FFI layer, `crates/purivox-dsp` core engine, and `crates/purivox-cli` interact.
- **Cancellation Algorithms and Tuning**: Read [Reference Cancellation](reference-removal.md) for frequency-domain complex subtraction, adaptive regularization, and reverberant power transfer.
- **Multi-Source Detection**: Read [Source Matching, the Timeline, and Segmented Rendering](matching.md) for acoustic fingerprinting, Viterbi piecewise matching, timeline rules, and engine selection geometry.
- **Multi-Platform Builds & CLI**: Read [Multi-Platform Architecture and Native CLI](web.md) for desktop, web, and standalone CLI packaging and runtime differences.
- **Development and Verification**: Read [Contributing](CONTRIBUTING.md) for architecture linting, Biome/Clippy/NSH test gates, and commit conventions.

> Technical documentation reflects the current codebase implementation. Synthetic benchmark metrics are used for regression verification; real-world quality should always be evaluated through comparative listening on live recordings.
