# Contributing

<p align="left">
  <a href="../CONTRIBUTING.md">简体中文</a> · <strong>English</strong>
</p>

This guide covers local environment setup, architecture layering rules, Rust and TSX/NSH coding conventions, 5-locale i18n maintenance, verification gates, and release procedures.

## Environment Setup

Purivox is built with **Rust (Edition 2024)**, **Bun**, and the **Native Shell CLI (`nsh` 0.9.0+)**. After cloning, install the frontend tooling:

```bash
bun install --frozen-lockfile
```

Verify your local setup:

```bash
nsh run                                          # Launch the native NSH desktop app
bun run verify                                   # Biome + architecture gate + nsh check/build/test
cargo test --workspace --release                 # Run pure Rust DSP & CLI tests
cargo run --release -p purivox-cli -- --selftest # End-to-end pipeline self-test
```

For URL fetching development or testing, ensure `yt-dlp` (and optionally `ffmpeg`) is on `PATH`.

## Architecture Layering Rules

Dependencies flow strictly downward:

```text
App.tsx ─▶ src/app/ ─▶ src/features/* ─▶ src/shared/ ─▶ ext/purivox-native ─▶ crates/purivox-dsp
                             │                │                                       ▲
                             └────▶ src/ui/ ◀─┘                                       │
                                      │                                       crates/purivox-cli
                                 nsh/base, nsh
```

- `src/ui/` imports only `nsh`, `nsh/base`, and sibling `src/ui/` modules — never `shared`, `features/*`, `app`, or `App.tsx`.
- `src/shared/` may import `src/ui/` and `purivox-native`, never `features/*`, `app`, or `App.tsx`.
- `src/features/*` never import other features, `app`, `App.tsx`, or `nsh/base` directly (all interactive controls come from `src/ui/`).
- `src/app/` never imports `App.tsx`.
- `crates/purivox-dsp` has zero `nsh-*` dependencies; `ext/purivox-native` keeps its own `[workspace]` and is excluded from root `Cargo.toml` so `.nsh/rust/` builds never collide with the root workspace.

Frontend boundaries are statically enforced by `scripts/check-architecture.mjs` (`bun run arch`).

## Coding Conventions

### Rust (`crates/`, `ext/`)

- Rust Edition 2024; never `unwrap()`/`expect()` on fallible user I/O or external processes. Return structured errors from `crates/purivox-dsp/src/error.rs`.
- Keep `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` completely clean.
- Keep `ext/purivox-native` as a thin FFI wrapper: all heavy compute, disk I/O, and subprocesses must run inside `nsh_core::blocking(...)`, never on the NSH engine thread.
- Derive `JsObject` / `PropEnum` (camelCase string unions) on all FFI DTOs so `.nsh/types/purivox-native.d.ts` stays accurate.
- Poll `CancellationToken` regularly inside decode, resample, match, stretch, block-cancel, and write loops.

### TSX, UI & Design System (`src/`, [DESIGN.md](../../DESIGN.md))

- **Tokens before values**: zero raw hex/RGBA colors, palette classes (`bg-zinc-*`), or arbitrary point literals (`p-[13px]`). Use semantic tokens from `theme.json` and the 4 pt spacing scale.
- **Component boundary**: features always use `src/ui/` wrappers instead of importing `nsh/base` directly.
- **Commands & shortcuts**: register window shortcuts once in `src/shared/commands.ts`, bind in `src/app/shortcuts.ts`, and mirror in `src/app/AppMenu.ts`.
- **Accessibility & motion**: every interactive control requires a visible `focus-visible:` ring, icon-only buttons require `accessibilityLabel`, and motion follows `DESIGN.md` tokens while respecting `reduceMotion()`.
- **Linting & formatting**: Biome recommended rules with tab indentation (`bun run lint` / `bun run format`); suppress inline with a reason rather than disabling rules globally.

### Audio & DSP Guidelines

- Output WAV files strictly preserve the stage recording's native sample rate and appropriate bit depth (16-bit for 8/16-bit PCM; 24-bit for 24/32-bit PCM, float, and lossy inputs) with zero artificial upsampling.
- Stream long files in `BLOCK_FRAMES` (262,144) chunks, use `memmap2` + page release on desktop, and write atomically via same-directory temp files.
- Evaluate DSP changes quantitatively with `purivox eval` and `purivox bench` (cancellation depth, engine choice, wall time, peak RSS) alongside comparative listening on real live recordings.

## Localization (i18n)

Five static TypeScript catalogues (`zh_cn`, `zh_tw`, `en_us`, `ja_jp`, `ko_kr`) are bundled under `src/shared/i18n/`:

1. **Key Parity**: Every added, renamed, or removed key must be updated across all five locales together.
2. **Taiwanese Traditional Chinese**: `zh_tw` uses Taiwanese technical terms (`檔案`, `取樣率`, `辨識`, `資料夾`, `位元深度`), never automated character conversion from `zh_cn`.
3. **Canonical Lexicon**: Preserve the four product terms (*stage / live recording*, *song source*, *live vocal*, *backing* — backing ≠ accompaniment).
4. **Decoupled Progress**: Rust emits untranslated `(key, values)` progress events that the NSH UI and CLI translate locally.

## Local Verification

Run the full verification suite before opening a PR or committing:

```bash
# Frontend + NSH gate (Biome + architecture + nsh check + nsh build + nsh test)
bun run verify

# Rust formatting, lints, and release tests
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --release

# CLI self-test, DSP evaluation, and performance benchmark
cargo run --release -p purivox-cli -- --selftest
cargo run --release -p purivox-cli -- eval
cargo run --release -p purivox-cli -- bench
```

For platform-rendered visual/screenshot tests:

```bash
nsh test App.tsx --target linux
nsh test App.tsx --target web --browser /usr/bin/google-chrome-stable
```

When editing docs, verify that `README.md` / `README_EN.md` and `docs/` / `docs/en/` remain paired file-for-file with zero broken internal links.

## Commit Conventions

- **Subject**: `type(scope): description` (imperative, lowercase, no trailing period). Types: `feat`, `fix`, `perf`, `refactor`, `docs`, `ci`, `build`, `chore`; scopes: `dsp`, `ui`, `native`, `cli`, `audio`, `i18n`, `isolation`, `settings`, `shared`, `release`.
- **Body**: Prose wrapped at 80 columns explaining context, constraints, and trade-offs.
- **Changelog**: User-facing changes update `CHANGELOG.md` with bilingual entries.

## Release Process (Maintainers)

1. Bump the version consistently in `nsh.json`, `package.json`, and the Rust crate manifests (`crates/`, `ext/`).
2. Add a matching `## v<version> — <date>` section to the top of `CHANGELOG.md`.
3. Commit and push an annotated tag:

```bash
git tag -a v2.0.0 -m "Purivox v2.0.0"
git push origin main --follow-tags
```

GitHub Actions (`release.yml`) runs the full verification gates, packages Desktop and Web builds via `nsh package`, builds standalone `purivox` CLI binaries, and publishes release artifacts with `SHA256SUMS`.
