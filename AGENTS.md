# Purivox — Repository Guidelines

Purivox (`purivox`): reference-guided vocal isolation for stage and live recordings. Built with
**Native Shell (NSH 0.9.0)** (TSX + Shadcn-style `src/ui/` + Bun + Biome) and a native **Rust**
DSP engine (`crates/purivox-dsp`, `ext/purivox-native`, `crates/purivox-cli`). AGPL-3.0-or-later.
`CLAUDE.md` symlinks here.

This file is the operating manual for anyone changing the code. `README.md` (Chinese) is
authoritative for users; `README_EN.md` and `docs/en/` are its translations, paired file-for-file.
`DESIGN.md` is the normative UI/UX design system and motion specification. The deeper technical
rationale lives in `docs/` — `architecture.md`, `reference-removal.md`, `matching.md`, `web.md`,
`CONTRIBUTING.md` — each with an English twin in `docs/en/`. Read this before you edit: most rules
below exist because skipping one cost someone time.

## Working Rules

1. **Never guess an interface.** Read the source or the docs before calling it.
2. **Clarify an ambiguous requirement first.** Ask, get the answer, then write code.
3. **Never invent the workflow.** Unclear product behaviour is confirmed, not reconstructed.
4. **Reuse before you add.** Look in `src/ui/` and `src/shared/`, then the feature package, or `crates/purivox-dsp`.
5. **Never break the architecture for convenience.** The layering is enforced by `bun run arch`.
6. **Say what you do not know.** Name the gap instead of writing over it.
7. **Map the blast radius before changing logic.** Grep the callers; measure DSP changes.
8. **Test by risk, not by volume.**
9. **Verify before you fix.** Reproduce the problem, do not hypothesise it.
10. **No speculative defensive code.** Handle the boundaries that actually occur.
11. **Comments are short and explain why.**
12. **Do not reinvent the wheel.** Prefer a maintained dependency or what is already in the tree.
13. **Write plainly.** No padding; bold labels a term, it does not make a sentence truer.
14. **Log deliberately.** At a level that matches the event — no silence, no flood.
15. **Never touch git history on your own.** Commit, push, tag and branch wait for an instruction.

## The Product

One pipeline, one workflow over it. The NSH desktop/web app and the native Rust CLI (`purivox-cli`)
are thin shells over the same `crates/purivox-dsp` engine.

Four names mean one thing each, and the UI strings already use them: the **stage/live recording**
is the file being processed, the **song source** is the released song it is cancelled against, the
**live vocal** is what survives, and the **backing** is the song source as the playback carried it
— the second export track, rendered from the source through the transfer the cancellation
estimated, so it keeps the source's quality instead of the capture's.

Backing is not *accompaniment*. The accompaniment is a song's instrumental; the backing is
whatever of the song source the stage playback actually carried, source vocals included. The code
uses the same names: `IsolationJob.stage` is the stage/live recording, `IsolationJob.sources` are
the song sources, and the CLI positionals follow them. `ReferenceJob` is only the whole-file
engine's input, which is why it names one `stage` and one `source`.

**Reference cancellation** aligns the stage/live recording against a song source (GCC-PHAT plus
clock-drift tracking), estimates a complex transfer, subtracts the prediction and soft-masks the
residual. The cancellation result *is* the output; there is no spatial post-processing.

One job takes the recording and one or more song sources, and the only operational difference
between one source and twenty is how many you add. The sources are matched against the recording
(`analyze_stage`), and every matched clip is cancelled out of its own stretch of it
(`render_stage_job`). A lone source about as long as the recording (within 1.0 s) *is* the
recording's own content and runs the whole-file path instead (`run_reference_job`), which aligns
the pair over its whole length and corrects a clock difference between them: a capture running at a
different tempo is exactly what stops the matcher placing the source, so the whole-file path keeps
1–2 dB more cancellation depth where it applies, while the matched clips are 2–4 dB better for a
song that starts inside a longer take. `run_isolation_job` is the one entry point, and the NSH app
(via `ext/purivox-native`) and `crates/purivox-cli` both call it.

Neural separation is out of scope in favour of dedicated tools such as UVR5. Do not add neural
separation models or runtimes.

## Layout

```text
nsh.json                     NSH manifest (id, version, theme.json, capabilities, purivox-native)
theme.json                   Semantic design tokens (light & dark color roles, radii)
App.tsx / App.test.tsx       NSH entry point (<Window id="main">, ErrorBoundary, ToastStack) & tests
package.json / biome.json    Bun workspace scripts & Biome linter/formatter config
Cargo.toml                   Rust workspace (members: crates/purivox-dsp, crates/purivox-cli)
scripts/check-architecture.mjs  Static import-layering gate (run via `bun run arch`)
assets/purivox.svg           Canonical brand mark

crates/purivox-dsp/          Pure Rust DSP & domain engine (feature-driven, zero nsh-* deps)
  src/error.rs               PurivoxError & Result
  src/shared/                progress.rs (CancellationToken, ProgressEvent),
                             audio/{io.rs (memmap2 + symphonia 0.6 + hound), resample.rs (rubato 5.1), analysis.rs}
  src/reference_removal/     dsp/{spectral.rs (realfft), rate.rs, stretch.rs (WSOLA), transfer.rs,
                             alignment.rs, local_repeats.rs, cancel.rs (Rayon block-parallel)} +
                             {models, fingerprints, segments, repeats, matching, timeline, rendering, outputs, engine}.rs
  src/fetch_audio/           cookies.rs, media.rs (yt-dlp wrapper), apple_music/ (wrapper-lite +
                             FairPlay ALAC fetch), secrets.rs (OS-keyring media-user-token), cache.rs
  src/playback/              player.rs (lock-free synchronized multi-track cpal 0.18 A/B/C player)

ext/purivox-native/          Standalone NSH native module (`#[native_module("purivox-native")]`)
  Cargo.toml                 Standalone [workspace] path-depending on crates/purivox-dsp
  src/lib.rs                 Thin FFI: Purivox, Downloads, JobHandle, AudioPlayer, JsObject DTOs

crates/purivox-cli/          Standalone native CLI binary (`purivox`)
  src/main.rs                `purivox mr`, `purivox fetch`, `purivox --selftest`, `eval`, `bench`

src/                         NSH TSX application (feature-driven)
  ui/                        Shadcn-style component primitives wrapping `nsh/base` + motion tokens
  shared/                    App signals/storage, commands, 5-locale i18n, formatters, native.ts,
                             shared DownloadDialog & downloadStore
  features/
    home/                    HomePage (studio launchpad)
    reference-removal/       studioStore, StudioPage, InputsPanel, ParamsPanel, StatusBar,
                             TimelineInspector, PreviewDeck, TelemetryStrip
    settings/                SettingsPage, UpdateDialog
  app/                       AppShell, AppMenu, shortcuts, navigation

docs/ & docs/en/             Chinese technical docs with file-for-file English twins
```

### Dependency DAG

Dependencies flow strictly downward. `bun run arch` (`scripts/check-architecture.mjs`) parses all
TS/TSX imports and fails the build on any violation:

```text
App.tsx ─▶ src/app/ ─▶ src/features/* ─▶ src/shared/ ─▶ purivox-native
                             │                │
                             └────▶ src/ui/ ◀─┘
                                      │
                                 nsh/base, nsh
```

- `src/ui/` imports only `nsh`, `nsh/base`, and sibling `src/ui/` files — never `shared`,
  `features/*`, `app`, or `App.tsx`.
- `src/shared/` may import `src/ui/` and `purivox-native`, never `features/*`, `app`, or `App.tsx`.
- `src/features/<name>/` never imports another feature, `app`, `App.tsx`, or `nsh/base` directly
  (all interactive controls come from `src/ui/`).
- `src/app/` never imports `App.tsx`.
- On the Rust side, `crates/purivox-dsp` has zero `nsh-*` dependencies so `cargo test` and
  `crates/purivox-cli` build and run independently of the NSH runtime. `ext/purivox-native` keeps
  its own `[workspace]` table and is excluded from root `Cargo.toml` so `.nsh/rust/` builds never
  collide with the root Cargo workspace.

## Pipelines

**One pipeline, two engines.** `crates/purivox-dsp/src/reference_removal/engine.rs:run_isolation_job`
matches the sources against the recording (`analyze_stage`), then picks the engine by geometry: a
lone source about as long as the recording (within 1.0 s) is the recording's own content and runs
the whole-file engine (`run_reference_job`); anything else runs the segmented engine
(`render_stage_job`) over the clips the matcher placed. Nothing matched with one source falls back
to the whole-file engine; nothing matched with several is an error, because cancelling a whole show
against one song removes the wrong content. An edited timeline is rendered as it stands — an
untouched one leaves the engine choice to the geometry.

**Whole-file** (`run_reference_job`): `read_audio` (Symphonia decoding WAV/FLAC/MP3/AAC/M4A/OGG/
Opus/AIFF/WebM) → upmix to stereo → resample the song source to the stage recording's rate
(`rubato` chunked sinc resampler) → optional `align_audio` (global tempo ratio + WSOLA + coarse lag
+ 16 kHz drift tracker + Lanczos-3 warp) → `process_audio` (46 ms window, or 93 ms where the source
explains clearly more of the recording; Rayon block-parallel over ~45 s blocks at 44.1 kHz, ≥2 s
overlap, cos²/sin² crossfade, mid/side masking, -1 dBFS ceiling) → peak/RMS stats → atomic WAV
(`hound`) at the stage recording's own rate and bit depth.

**Segmented** (`render_stage_job`): the recording is read once into the output buffer, then each
enabled clip reads and resamples its source, stretches it by the clip's tempo ratio, aligns the
slice (drift tracking or multipath line fit, gated by narrowband alignment score), cancels with
`process_audio`, and blends the result in over a 50 ms crossfade. Unmatched ranges are copied
through untouched, so the backing track is silent where nothing was cancelled. With
`IsolationJob.stack` on, every credible placement of every source is kept and cancelled
sequentially out of the running residual while their backings are summed.

**Native execution & cancellation**: in `ext/purivox-native`, all CPU, disk I/O, and `yt-dlp`
subprocess work runs inside `nsh_core::blocking(...)` (which internally parallelises DSP blocks
with Rayon) so the NSH engine thread never blocks. Progress flows via
`tokio::sync::mpsc::unbounded_channel` to an engine-thread task invoking JS callbacks. Cooperative
cancellation uses `CancellationToken(Arc<AtomicBool>)` exposed through `JobHandle.cancel()` in the
app and `ctrlc` (SIGINT → exit 130) in `purivox-cli`.

## Conventions & Invariants

### Rust (`crates/`, `ext/`)

- Edition 2024; zero `unwrap()`/`expect()` on fallible user I/O or external input. Domain errors
  live in `crates/purivox-dsp/src/error.rs` and map cleanly to CLI exit codes (validation/missing
  file → 2, cancellation → 130, unexpected error → 1) and JS rejections in `ext/purivox-native`.
- `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` must stay clean.
- Keep `crates/purivox-dsp` free of `nsh-*` dependencies. Every public type exposed across
  `ext/purivox-native` uses `#[derive(JsObject)]` or `#[derive(PropEnum)]` (camelCase string
  unions) so `.nsh/types/purivox-native.d.ts` stays accurate and zero-boilerplate.
- Never swallow `CancellationToken` checks inside heavy loops (decode, resample, match, stretch,
  block cancel, write).

### TSX, UI & Design System (`src/`, `DESIGN.md`)

- **Tokens before values**: zero raw hex/RGBA/HSLA colors, zero palette classes (`bg-zinc-*`,
  `bg-indigo-*`), and zero arbitrary point literals (`p-[13px]`) in components or features. Every
  color and radius comes from `theme.json` via semantic Tailwind classes; spacing uses the 4 pt
  scale.
- **Behavior from `nsh/base`, presentation from `src/ui/`**: features never import `nsh/base`
  directly. Use `src/ui/` wrappers (`Button`, `Input`, `Select`, `Slider`, `Switch`, `Checkbox`,
  `Tabs`, `SegmentedControl`, `Dialog`, `Sheet`, `Popover`, `Menu`, `ContextMenu`, `Tooltip`,
  `Card`, `Badge`, `Progress`, `ListRow`, `Toast`, `EmptyState`).
- **Persistent workspace**: `StudioPage` stays mounted and hides when viewing Home or Settings so
  active jobs, analysis state, and synchronized A/B audio previews are never discarded on navigation.
- **Single command registry & shortcuts**: all window shortcuts (`Mod+O`, `Mod+Shift+O`, `Mod+D`,
  `F5`, `Mod+Enter`, `Esc`, `Mod+P`, `Mod+Shift+A`, `Mod+\`, `Mod+1/2/3`, `Mod+,`) live in
  `src/shared/commands.ts`, are bound once in `src/app/shortcuts.ts` via `keymap.bind()`, and are
  mirrored in `src/app/AppMenu.ts`.
- **Responsive layout**: desktop minimum `480 × 520pt`; sidebar auto-collapses from `216pt` to
  `56pt` below `860pt`; Studio splits into two panes (`340pt` left inspector + flexible right
  canvas) at `>= 1024pt` and stacks into a single column below `1024pt`.
- **Motion & accessibility**: follow the token table and screen motion inventory in `DESIGN.md`;
  respect `reduceMotion()`. Every interactive control has a visible `focus-visible:` ring, icon
  buttons carry `accessibilityLabel`, and transport controls with visible text labels carry no
  tooltips.
- **Code style**: Biome recommended rules with tab indentation (`bun run lint` / `bun run format`).
  Suppress rules inline with a reason rather than disabling them globally.

### i18n

- Five bundled TypeScript catalogues live in `src/shared/i18n/` (`zh_cn`, `zh_tw`, `en_us`,
  `ja_jp`, `ko_kr`) with zero runtime fetch drift. Language is reactive app state in
  `src/shared/store.ts`; switching updates all live bindings and `AppMenu` immediately.
- Search existing keys before adding a new one. Every added or removed key must be updated across
  all five locales together.
- `zh_tw` is Taiwanese usage (`檔案`, `取樣率`, `辨識`, `資料夾`, `位元深度`), not a character
  conversion of `zh_cn`.
- Rust progress events carry untranslated `(key, values)` tuples so both the NSH frontend and
  `purivox-cli` translate progress locally into any of the five locales.

### Audio & Memory

- An export matches the file it came from: `AudioData` carries `bit_depth` alongside `sample_rate`,
  and `write_wav_atomic` / `analyze_audio` read them off `AudioData`. `WAV_BIT_DEPTHS` is `(16, 24)`
  — 8/16-bit PCM stays 16-bit, everything wider or lossy goes to 24-bit PCM. Never upsample for a
  nicer-looking number.
- Stream in `BLOCK_FRAMES` (`262 144`) blocks. On desktop targets, `AudioData` maps a temporary
  file via `memmap2` and releases inactive pages (`madvise(MADV_DONTNEED)` on Unix); on `wasm32`,
  it allocates directly on the heap to avoid double-copying through a virtual filesystem.
- Synchronized preview playback (`crates/purivox-dsp/src/playback/player.rs`) runs lock-free on
  `cpal` over decoded/mapped PCM so A/B/Original switching (`Live vocal` / `Backing` / `Stage`)
  happens at the exact same sample frame with zero latency.

## Commands

```bash
# Install JS/TS tooling (Biome)
bun install --frozen-lockfile

# Run the NSH desktop app
nsh run

# Full frontend + NSH verification gate
bun run verify                    # lint + arch + nsh check + nsh build + nsh test
bun run lint                      # biome check
bun run format                    # biome check --write
bun run arch                      # scripts/check-architecture.mjs
nsh check                         # Rust native module + TypeScript typecheck
nsh build                         # NSH bundle & manifest/capability check
nsh test                          # Headless NSH component & app tests
nsh test App.tsx --target linux   # Visual / screenshot test on desktop Linux (GTK 4)
nsh test App.tsx --target web --browser /usr/bin/google-chrome-stable

# Rust DSP engine & CLI
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace            # Debug unit & integration tests
cargo test --workspace --release  # Release tests & DSP benchmarks

# Native CLI (`purivox`)
cargo run --release -p purivox-cli -- --version
cargo run --release -p purivox-cli -- --selftest
cargo run --release -p purivox-cli -- mr <stage> <source>... <out.wav> --strength 75 --sigma 8 --align --lang zh_cn
cargo run --release -p purivox-cli -- fetch <link>      # or: <keywords> [--music] [--limit N] [--pick N]
cargo run --release -p purivox-cli -- fetch --list
cargo run --release -p purivox-cli -- eval              # Synthetic cancellation & isolation A/B suite
cargo run --release -p purivox-cli -- bench             # Phase-by-phase timing & peak RSS benchmark

# Packaging (Desktop & Web)
nsh package --target linux --format deb   # also rpm, appimage; targets: macos, windows, web
```

Language keys: `zh_cn`, `zh_tw`, `en_us`, `ja_jp`, `ko_kr`.

## Testing

- **Rust DSP & pipeline tests** live in `crates/purivox-dsp` (`cargo test --workspace --release`).
  DSP changes are accepted on measurement, not argument: run `purivox --selftest`, `purivox eval`,
  and `purivox bench` to compare cancellation depth, engine selection, wall time, and peak RSS.
  Synthetic metrics are regression evidence only and claim nothing about real music.
- **NSH UI & integration tests** live in `App.test.tsx` and alongside `src/` modules (`nsh test`).
  Visual screenshot checks require a real platform target (`--target linux` or `--target web`).
- **Architecture gate**: `bun run arch` (`scripts/check-architecture.mjs`) enforces the TS/TSX
  dependency DAG and blocks direct `nsh/base` imports from `src/features/*`.
- **No test reaches a real network host**: update checks and download tests mock or use local
  fixtures.

**Before you call a change done:**

- `bun run verify` (`biome check`, `bun run arch`, `nsh check`, `nsh build`, `nsh test`) is clean.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and
  `cargo test --workspace --release` pass.
- A DSP change includes `purivox eval` and `purivox bench` deltas.
- A UI change was verified in both narrow (`< 620pt`) and wide (`>= 1024pt`) viewports and in both
  light and dark themes.
- Any new or changed UI string exists in all five locales under `src/shared/i18n/`.
- Any documentation change keeps `docs/` (Chinese) and `docs/en/` (English) paired file-for-file
  with zero broken links.

## Tooling

- **NSH**: Native Shell `0.9.0` (`nsh.json`, `theme.json`, `nsh-core`, `nsh-base`), generating
  `.nsh/types/purivox-native.d.ts` from `ext/purivox-native`.
- **JS/TS**: Bun + TypeScript + Biome (`@biomejs/biome` 2.6+, tab indent).
- **Rust**: Edition 2024 toolchain; `symphonia` 0.6 (audio decoding), `hound` (WAV writing),
  `rubato` 5.1 (sinc resampling), `realfft` (FFT), `rayon` (block parallelism), `memmap2`
  (large-file mapping), `cpal` 0.18 (synchronized low-latency audio output), `clap` (CLI).
- **External optional tools**: `yt-dlp` (required only for URL/keyword audio fetching) and `ffmpeg`
  (optional WAV extraction for fetched tracks; when absent, `symphonia` decodes the original
  container directly).

## Commits & Releases

Rule 15 first: none of this happens until you are asked. When you are:

- Commits land on `main`. The history is linear and single-author, so do not open a branch first
  unless explicitly asked for a branch or pull request.
- Subject: `type(scope): what changed`, imperative and lower case, no trailing period. Types:
  `feat`, `fix`, `perf`, `refactor`, `docs`, `ci`, `build`, `chore`; scopes: `dsp`, `ui`, `native`,
  `cli`, `audio`, `i18n`, `isolation`, `settings`, `shared`, `release`.
- Body: prose wrapped at 80 columns, in English, explaining why the change looks like this — the
  problem, the constraint that decided the design, what was rejected and why.
- `CHANGELOG.md` gets one bilingual section per released version. The release workflow publishes
  the section whose heading matches the tag, and the in-app `UpdateDialog` displays that text.
- A release tag is `v<version>` and must match `nsh.json` and the Rust crate versions. CI builds
  and packages NSH desktop bundles (Linux `.deb`/`.rpm`/AppImage, macOS, Windows), the Web target,
  and standalone `purivox-cli` binaries with `SHA256SUMS`.
