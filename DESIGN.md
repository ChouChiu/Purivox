# Purivox Design System & UX Specification (NSH)

This document is the normative design and interaction specification for **Purivox** built on **Native Shell (NSH)** (`TSX` + Rust `purivox-native` `nshm` crate). It governs the visual language, semantic theme tokens, `src/ui/` Shadcn-inspired component library, screen layouts, keyboard and accessibility contracts, motion inventory, and 5-locale interface copy.

All implementation work in `src/ui/`, `src/shared/`, `src/features/`, and `src/app/` must follow this specification alongside the NSH Design Guides and Coding Guides.

---

## 1. Design Thesis & Product Principles

Purivox is a reference-guided vocal isolation studio for stage and live recordings. Its interface should feel **native, quiet, studio-grade, and precise** — closer to Linear, Raycast, or a modern audio workstation than a web dashboard.

1. **Clarity before personality.** The primary workflow (Stage Recording → Song Sources → Timeline & Isolated Vocal/Backing) is immediately legible without guessing.
2. **One pipeline, one workspace.** Whether cancelling one song or twenty from a full concert recording, every job happens in one unified studio workspace.
3. **Tokens before values.** Zero raw hex/RGBA/HSLA colors, zero palette classes (`bg-zinc-*`, `bg-indigo-*`), and zero arbitrary point literals (`p-[13px]`) in component or feature code. Every visual value resolves from `nsh.json` theme tokens and the 4 pt Tailwind spacing scale.
4. **Behavior from `nsh/base`, presentation from `src/ui/`.** Every interactive control in `src/ui/` wraps its semantic `nsh/base` counterpart (`Button`, `Input`, `Select`, `Slider`, `Switch`, `Checkbox`, `Tabs`, `Dialog`, `Sheet`, `Popover`, `Menu`, `ContextMenu`, `Tooltip`, `ToastStack`). Features never import controls from `nsh/base` directly.
5. **State must be visible.** Hover, press, focus-visible, selected, open, disabled, loading, and error states are explicitly designed for every control.
6. **Keyboard & accessibility are requirements.** Every action completes by keyboard alone (`Tab`, arrows, `Enter`/`Space`, `Escape`, and window shortcuts) with visible `focus-visible:` rings and screen-reader roles/names.

---

## 2. Target Platforms & Density

| Target Family | Shell & Chrome | Control Density | Hit Targets |
|---|---|---|---|
| **Desktop** (macOS, Linux, Windows — primary) | Custom themed title bar (`titleBar: { style: "hidden", height: 40 }`), collapsible navigation rail, native `Menu.setApplicationMenu`, resizable split workspace, anchored popups | Medium default (`32pt` controls, `14–16pt` icons); Compact (`24pt`) inside dense timeline table cells | Comfortable pointer targets + full keyboard navigation |
| **Web** (desktop viewport) | Shares exact desktop design and breakpoints | Same as desktop | Same as desktop |
| **Narrow / Portrait** (`< 620pt` width) | Minimum desktop window `480 × 520pt`; sidebar collapses to icon rail or drawer; 2-lane studio stacks into single column | Medium default | Full-width controls where stacked |

---

## 3. Feature-Driven Directory Layout & Dependency Rules

Dependencies flow strictly downward. Features never import each other, and features never import `nsh/base` controls directly. Enforced by `scripts/check-architecture.mjs`.

```text
nsh.json                         # Manifest, semantic theme tokens (light & dark), capabilities
App.tsx                          # Entry: mount(App), <Window id="main">, ErrorBoundary, ToastStack
src/
  app/
    AppShell.tsx                 # Custom title bar + collapsible sidebar + persistent workspace mount
    AppMenu.ts                   # Native Menu.setApplicationMenu kept in sync via effect()
    shortcuts.ts                 # Window-level keymap.bind() wired to shared/commands.ts
    navigation.ts                # Active section signal ("home" | "studio" | "settings")
  ui/                            # App-owned Shadcn-style component layer wrapping nsh/base
    tokens.ts                    # Typed size scale (xs/sm/md/lg) & shared popup surface classes
    motion.ts                    # Motion tokens (durations, easings, distances, scales) + reduceMotion()
    Icon.tsx                     # Single Lucide SVG icon family (token-tinted; zero text/emoji glyphs)
    Button.tsx                   # Button & IconButton (primary, secondary, outline, ghost, destructive)
    Input.tsx                    # Input, SearchInput, Field (label, control, help/error, a11y)
    Select.tsx                   # Wraps nsh/base Select (trigger-width popup on desktop)
    Slider.tsx                   # Wraps nsh/base Slider (continuous scrub, keyboard step)
    Switch.tsx                   # Wraps nsh/base Switch (styled trackClass + thumbClass)
    Checkbox.tsx                 # Wraps nsh/base Checkbox (checked + indeterminate)
    Tabs.tsx                     # Tabs & SegmentedControl (wraps nsh/base Tabs / ToggleGroup)
    Dialog.tsx                   # Form Dialog (wraps nsh/base Dialog) & confirmAlert() (AlertDialog.show)
    Sheet.tsx                    # Wraps nsh/base Sheet
    Popover.tsx                  # Wraps nsh/base Popover
    Menu.tsx                     # Wraps nsh/base Menu, MenuItem, MenuSeparator, Submenu, ContextMenu
    Card.tsx                     # Flat bordered surface (bg-card border-border rounded-(--radius-lg))
    Badge.tsx                    # Neutral default + scarce semantic (success, warning, destructive, info)
    Progress.tsx                 # Determinate & indeterminate linear progress bar
    Tooltip.tsx                  # Wraps nsh/base Tooltip (desktop pointer only)
    ListRow.tsx                  # Standardized list row geometry, spines, hover/selected/active wash
    Toast.tsx                    # Wraps nsh/base ToastStack + toast() helper
    EmptyState.tsx               # Icon + title + muted description + optional action
    Feedback.tsx                 # Separator, Skeleton, Spinner, Alert
    Gallery.tsx                  # Dev-only component gallery (all variants/sizes/states in light & dark)
  shared/
    store.ts                     # App-wide signals (language, theme, logLevel, cookies, updateState) + Storage
    commands.ts                  # Single command registry (id, labelKey, shortcut, enabled, run)
    i18n/                        # 5-locale static catalogues (zh_cn, zh_tw, en_us, ja_jp, ko_kr) + t()
    format.ts                    # formatClock(sec, millis?), parseClock, parseRange, formatDb, formatBytes
    native.ts                    # Typed re-export / wrapper over "purivox-native" (Purivox, Downloads, AudioPlayer, JobHandle)
    download/
      DownloadDialog.tsx         # Shared URL/keyword search + cache modal (YouTube / YouTube Music)
      downloadStore.ts           # Search, fetch, cache signals & cooperative cancellation
  features/
    home/
      HomePage.tsx               # Quiet studio launchpad: brand mark, drop/pick stage, 3-step mental model
    reference-removal/
      studioStore.ts             # Stage, sources, params, analysis, waveform, job progress, clock, A/B player
      StudioPage.tsx             # 2-lane responsive workspace (left inspector rail + right studio canvas)
      InputsPanel.tsx            # Stage recording drop/pick + smart output path + Sources list
      ParamsPanel.tsx            # Export tracks SegmentedControl, Strength Slider, Stack Switch
      StatusBar.tsx              # Progress bar, phase text, 00:00.000 clock, Find songs / Isolate / Cancel
      TimelineInspector.tsx      # Dual view: interactive visual waveform/clip track + editable segment list
      PreviewDeck.tsx            # Synchronized A/B/Original switcher, waveform scrubber, transport, volume
      TelemetryStrip.tsx         # Output AudioStats grid (hidden until result exists; clip warning badge)
    settings/
      SettingsPage.tsx           # Grouped settings list (General, Downloads, Diagnostics, Updates)
      UpdateDialog.tsx           # Release notes Markdown dialog + external Release link
```

Dependency DAG:
```text
App.tsx ─▶ src/app/ ─▶ src/features/* ─▶ src/shared/ ─▶ purivox-native
                             │                │
                             └────▶ src/ui/ ◀─┘
                                      │
                                 nsh/base, nsh
```

---

## 4. Semantic Theme Tokens (`nsh.json`)

Purivox's acoustic accent is anchored to its brand mark (`#5B5CE2` indigo from `src/resources/purivox.svg`), paired with neutral studio zinc surfaces for high legibility in both light and dark modes.

### 4.1 Color Roles

| Token | Light | Dark | Usage |
|---|---|---|---|
| `background` | `#F8F8FA` | `#09090D` | Main window canvas |
| `foreground` | `#111114` | `#F4F4F6` | Primary text and strong icons |
| `sidebar` | `#F1F1F5` | `#0F0F15` | Persistent navigation rail |
| `sidebar-foreground` | `#18181B` | `#E4E4E9` | Sidebar labels and icons |
| `card` | `#FFFFFF` | `#14141C` | Flat bordered content panels |
| `card-foreground` | `#111114` | `#F4F4F6` | Text inside cards |
| `well` | `#EFEFF4` | `#1B1B25` | Recessed dropzones, waveform wells, and transport decks |
| `popover` | `#FFFFFF` | `#1C1C26` | Shared surface for Menu, Popover, Select, Dialog, Tooltip |
| `popover-foreground` | `#111114` | `#F4F4F6` | Text inside popups and dialogs |
| `muted` | `#ECECF0` | `#22222E` | Subtle wells, disabled tracks, inactive pills |
| `muted-foreground` | `#646470` | `#9494A3` | Supporting descriptions, metadata, timestamps, hints |
| `primary` | `#5253E0` | `#7273F5` | Principal commit button, active slider fill, playhead |
| `primary-foreground` | `#FFFFFF` | `#FFFFFF` | Text/icon on `primary` |
| `primary-hover` | `#4546CC` | `#8485FA` | Primary button hover |
| `primary-active` | `#3A3BB8` | `#5B5CE2` | Primary button pressed |
| `secondary` | `#ECECF1` | `#242430` | Ordinary visible actions (`Find songs`, `Browse…`, `Fetch…`) |
| `secondary-foreground` | `#18181B` | `#F4F4F6` | Text/icon on `secondary` |
| `secondary-hover` | `#E2E2E9` | `#2D2D3B` | Secondary button hover |
| `secondary-active` | `#D7D7E0` | `#363646` | Secondary button pressed |
| `accent` | `#EEF0FF` | `#232442` | Selected nav item, selected list row, hovered menu item |
| `accent-foreground` | `#3B3CC2` | `#B8B9FF` | Text/icon on `accent` |
| `destructive` | `#DC2626` | `#EF4444` | Destructive actions, validation errors, clip alerts |
| `destructive-foreground` | `#FFFFFF` | `#FFFFFF` | Text/icon on `destructive` |
| `destructive-hover` | `#B91C1C` | `#F87171` | Destructive button hover |
| `destructive-active` | `#991B1B` | `#DC2626` | Destructive button pressed |
| `success` | `#16A34A` | `#22C55E` | Completed job status, healthy signal level |
| `warning` | `#D97706` | `#F59E0B` | Manual clip marker, near-0 dBFS peak warning, tight path notice |
| `info` | `#2563EB` | `#60A5FA` | Informational status banners |
| `border` | `#E2E2EA` | `#272734` | 1 pt hairlines between regions and cards |
| `input` | `#D0D0DC` | `#39394B` | Text field and select trigger borders |
| `ring` | `#5253E0` | `#8485FA` | Keyboard `focus-visible:` ring |
| `wave-stage` | `#64748B` | `#71718A` | Original stage waveform & ghost comparison overlay |
| `wave-vocal` | `#5253E0` | `#7C7DF8` | Full song clip blocks & live vocal waveform |
| `wave-backing` | `#0D9488` | `#2DD4BF` | Backing track waveform & active backing indicator |
| `wave-gap` | `#A1A1AA` | `#52525B` | Unmatched stage gaps (talk / ads / empty stage) |
| `meter-ok` | `#16A34A` | `#22C55E` | Stereo level meter nominal zone (< −12 dBFS) |
| `meter-warn` | `#D97706` | `#F59E0B` | Stereo level meter hot zone (−12 to −3 dBFS) |
| `meter-clip` | `#DC2626` | `#EF4444` | Stereo level meter peak/clip zone (> −3 dBFS) |

### 4.2 Radii, Spacing & Typography

- **Radii** (concentric hierarchy — `inner ≈ max(0, outer − gap)`):
  - `radius`: `0.375rem` (`6pt`) — buttons, inputs, selects, popups, tooltips
  - `radius-lg`: `0.625rem` (`10pt`) — cards, dialogs, dropzones, timeline container
  - `radius-inset`: `0.25rem` (`4pt`) — badges, compact table inputs, segmented inner pills
  - `radius-full`: `9999px` — switch thumbs, circular dots, radio indicators
- **Spacing** (Tailwind 4 pt scale):
  - `gap-0.5` (2 pt): optical icon/baseline nudge
  - `gap-1` (4 pt): icon-to-label in `sm` buttons, title-to-description
  - `gap-2` (8 pt): icon-to-label in `md` buttons, dialog footer buttons, toolbar items
  - `gap-3` (12 pt): form rows, source/timeline list padding
  - `gap-4` (16 pt): card padding, inspector group separation
  - `gap-6` (24 pt): major section boundaries
- **Typography**:
  - Platform UI font for all interface copy; monospace + `tabular-nums` strictly for clocks (`00:00.000`), dBFS values, sample rates, speed ratios (`1.000×`), and shortcut labels.
  - Scale: `text-xs` (12 pt — labels, column headers, telemetry captions), `text-sm` (14 pt — body, controls, table rows), `text-base` (16 pt — section & dialog titles), `text-xl` (20 pt — page titles).
  - Never below 12 pt for readable text. Respect user `fontScale()` by using `min-h-*` and padding rather than fixed heights on text containers.
- **Elevation**:
  - Base regions (`background`, `sidebar`, `card`) are flat with `border-border` hairlines — no shadows on cards.
  - Floating overlays (`Menu`, `Popover`, `Select`, `Tooltip`, `Dialog`, `Toast`) share one surface: `rounded-(--radius) border border-border bg-popover shadow-lg`.

---

## 5. Core `src/ui/` Component Standards

Every component in `src/ui/` wraps its `nsh/base` counterpart, uses one unified `size` scale (`xs: 20pt`, `sm: 24pt`, `md: 32pt`, `lg: 38pt`), keeps the default cursor on controls (`cursor-pointer` only on external `role="link"`), and exposes semantic props only (never color/radius overrides).

| `src/ui/` Component | Wraps (`nsh/base`) | Variants / Sizes / Contract |
|---|---|---|
| `Icon` | `Image` / SVG | Single **Lucide** SVG icon family (`strokeWidth` consistent, token-tinted). Sizes: `xs` (12pt), `sm` (14pt), `md` (16pt), `lg` (20pt). Zero text glyphs or emoji. |
| `Button` / `IconButton` | `Button` | Variants: `primary` (one default commit per decision surface), `secondary`, `outline`, `ghost`, `destructive`. Sizes: `xs`/`sm`/`md`/`lg`. `loading` keeps width, dims slightly, shows `Spinner`, prevents duplicate press. `IconButton` is square and requires `accessibilityLabel`. |
| `Input` / `SearchInput` / `Field` | `Input` | `Field` renders visible label above control (`accessibilityLabel` bound), `Input`, and help/error line (`accessibilityDescribedBy` + `accessibilityState={{ invalid }}`). Validates on submit/blur, not mid-keystroke. |
| `Select` | `Select` | Trigger matches `Input` height and horizontal padding; popup matches trigger width on desktop (`popupClass` shared surface), Lucide `ChevronDown` trailing icon. |
| `Slider` | `Slider` | Styled `trackClass` (`h-1.5 rounded-full bg-muted`), `rangeClass` (`bg-primary`), `thumbClass` (`size-4 rounded-full border border-primary bg-background shadow-sm focus-visible:ring-2`). |
| `Switch` | `Switch` | `trackClass` (`w-10 rounded-full bg-muted p-0.5 transition-colors checked:bg-primary`), `thumbClass` (`size-4 rounded-full bg-background shadow-sm transition-transform checked:translate-x-5`). |
| `Checkbox` | `Checkbox` | `indicatorClass` (`size-4 items-center justify-center rounded-(--radius-inset) border border-input checked:border-primary checked:bg-primary indeterminate:border-primary indeterminate:bg-primary`) with Lucide `Check` / `Minus` icon. |
| `Tabs` / `SegmentedControl` | `Tabs` / `ToggleGroup` | Single sliding selection pill (`timing`, `base`, `ease-in-out`). End segments follow outer container inner radius; middle segments square. |
| `Dialog` / `confirmAlert` | `Dialog` / `AlertDialog` | Desktop `Dialog` uses `backdropClass="bg-transparent"` + `border-border bg-popover shadow-lg`. Footer: `Cancel` first, specific verb `primary` last. Destructive confirmations always call `AlertDialog.show` with `role: "destructive"`. |
| `Sheet` / `Popover` / `Tooltip` | Same names | Shared popup surface (`bg-popover border-border shadow-lg`). `Tooltip` only on desktop pointer for icon-only controls or shortcut hints — never on transport buttons with visible labels. |
| `Menu` / `ContextMenu` | `Menu` / `Submenu` / `ContextMenu` | Shared popup surface; nested groups (Appearance, Language) always use `Submenu` (cascading on desktop), never inline accordions. |
| `Card` / `Badge` / `Progress` / `ListRow` / `Toast` / `EmptyState` | Primitives / `ToastStack` | `Badge` defaults to neutral (`bg-muted text-muted-foreground`); semantic variants (`success`, `warning`, `destructive`, `info`) used sparingly. `ListRow` enforces fixed alignment spines across icon, label, metadata, numbers (`tabular-nums`), and trailing actions. |

`src/ui/Gallery.tsx` renders every `src/ui/` component in all variants, sizes, and states (rest, hover, pressed, selected, focus-visible, disabled, loading, invalid) in both light and dark modes for visual verification before feature work.

---

## 6. Screen Architecture & UX Flows

### 6.1 App Shell (`src/app/AppShell.tsx` & `AppMenu.ts`)
- **Custom Desktop Title Bar**: `titleBar: { style: "hidden", height: 40 }`. Sidebar and content carry their own surface backgrounds (`bg-sidebar`, `bg-background`) cleanly to the top edge with zero OS-colored strip. Native window control insets read from `titleBar()`. Background carries `.window_drag(true)`, interactive elements `.window_drag(false)`.
- **Navigation Rail**:
  - Width: `216pt` expanded (`min-w-48 max-w-60`), auto-collapses to `56pt` icon rail below `860pt` window width (manual toggle `Mod+\`).
  - Header: Purivox SVG mark (`src/resources/purivox.svg`, `24×24pt`) + `Purivox` title + muted version (`vX.Y.Z` from `Purivox.version()`).
  - Primary nav items: `Home`, `Vocal Isolation` (default active when files dropped or launched with args).
  - Footer: `Settings` nav item + quick `Menu` for Appearance (`Submenu`: System / Light / Dark) and Language (`Submenu`: 5 locales).
  - Selection uses `bg-accent text-accent-foreground` full-pill fill (no left-edge indicator bar).
- **Persistent Workspace**: `StudioPage` stays mounted (`hidden` when viewing Home or Settings) so an active job or audio preview never resets on navigation.
- **Native Application Menu (`Menu.setApplicationMenu`)**: Built in an `effect()` reacting to locale, theme, and command enabled states:
  - **Purivox**: About, Settings… (`Mod+,`), Check for Updates…, Hide / Hide Others / Show All / Quit.
  - **File**: Open Stage Recording… (`Mod+O`), Add Song Sources… (`Mod+Shift+O`), Add Folder…, Fetch Audio… (`Mod+D`).
  - **Edit**: Undo, Redo, Cut, Copy, Paste, Select All (native roles).
  - **Isolation**: Find Songs (`F5`), Isolate Vocals (`Mod+Enter`), Cancel (`Esc`), Play / Pause Preview (`Mod+P`), Switch A/B Track (`Mod+Shift+A`).
  - **View**: Toggle Sidebar (`Mod+\`), Appearance submenu, Language submenu, Enter Full Screen.
  - **Window**: Minimize, Zoom, Close.
  - **Help**: Keyboard Shortcuts, Release Page, Report an Issue.

### 6.2 Home (`src/features/home/HomePage.tsx`) — Studio Launchpad
A calm, purposeful entry screen centered at `max-w-3xl`:
1. **Header**: Purivox SVG mark (`40×40pt`) + title (`Welcome to Purivox`) + one-sentence subtitle (`Cancel the backing out of a stage / live recording with its song sources: add one source or a whole show's worth.`).
2. **Primary Drop / Pick Surface**: Flat bordered `Card` with dashed inner well. Dropping an audio file (or pressing `Open stage recording…` / `Open workspace`) loads it into `studioStore` via `Purivox.probeAudio()` and switches immediately to `StudioPage`.
3. **3-Step Mental Model Strip**: Hairline-separated 3-column horizontal strip (stacks vertically below `620pt`):
   - `1. Stage recording` — Pick a live clip or full concert take.
   - `2. Song sources` — Add one song or a whole setlist in any order.
   - `3. Vocal & backing` — Inspect matches on the timeline, isolate, and A/B preview.

### 6.3 Vocal Isolation Studio (`src/features/reference-removal/StudioPage.tsx`)
Master-detail DAW-inspired workspace (`min window 480×520pt`):
- **Wide (`>= 1024pt`)**: Two panes side-by-side: **Left Inspector Rail** (`340pt`, independent `Scroll`) + `1pt` vertical `border-border` hairline + **Right Studio Canvas** (`flex-1 min-w-0`, fixed top Action/Status Deck, scrollable middle Timeline Inspector, docked bottom A/B Preview Deck).
- **Narrow (`< 1024pt`)**: Single-column `Scroll` preserving task order: Inputs → Sources → Options → Action/Status Deck → Timeline → Preview & Telemetry.

#### Left Inspector Rail
1. **Stage Recording & Output (`InputsPanel.tsx`)**:
   - **Stage Recording**: Empty state shows a compact drop/pick row (`Browse…` `Mod+O`, `Fetch…` `Mod+D`). Once loaded (`Purivox.probeAudio`), displays filename (truncated with full path tooltip), metadata line (`03:45 · 48 kHz · 24-bit · Stereo` in `tabular-nums`), and replace/fetch icon buttons.
   - **Output Path**: `Field` with auto-generated path from `Purivox.defaultOutputPath(stage, tracks)` (updates automatically on track mode change unless user edited), `Browse…` button, and inline conflict error from `Purivox.validateJob(req)` (`warn_same_inputs`, `warn_output_conflict`).
2. **Song Sources (`InputsPanel.tsx`)**:
   - Header: `Song sources` + count `Badge` + compact toolbar (`+ Files`, `+ Folder`, `Fetch…`).
   - Virtualized `List` (or `EmptyState` when empty): each row shows Lucide `Music` icon, filename, probed duration + sample rate (`tabular-nums`), and trailing remove `IconButton` + `ContextMenu` (`Remove`, `Reveal in folder`). Selecting a source highlights it as the default source for `+ Add segment`.
3. **Processing Options (`ParamsPanel.tsx`)**:
   - **Export**: `SegmentedControl` (`Vocal` | `Backing` | `Both`).
   - **Cancellation strength**: `Slider` (`0–100`, default `75`) with end-aligned `tabular-nums` `%` value.
   - **Cancel every source (`stack`)**: `Switch` with concise muted description; toggling invalidates existing `StageAnalysis` (since stacking changes clip placement).

#### Right Studio Canvas
1. **Action & Status Deck (`StatusBar.tsx`)**:
   - Top horizontal bar with `border-b border-border px-4 py-3`:
   - Left: status message (or missing-input guidance when idle and inputs incomplete) + linear `Progress` bar (when running or finished).
   - Right: fixed-width `00:00.000` elapsed clock (`tabular-nums`, reserved width so ticks never jitter neighbors), `Cancel` (`outline`, enabled only while running, `Esc`), `Find songs` (`secondary`, `F5`), and `Isolate vocals` (`primary`, `Mod+Enter`).
   - Wired to `JobHandle` for cooperative cancellation; progress events arrive via `ProgressEvent { value, key, values }` and translate through `t(key, values)`.
2. **Visual Waveform & Timeline Inspector (`TimelineInspector.tsx`)**:
   - **Empty State** (before analysis): Quiet `EmptyState` explaining "Run Find songs (F5) to inspect matched sections, or start directly to process."
   - **Visual Track Bar** (once stage is probed / analyzed):
     - Renders stage waveform peaks from `Purivox.computeWaveform(stagePath, 240)` as a crisp mirrored bar envelope (`bg-muted-foreground/25`).
     - Overlays proportional horizontal clip regions from `StageAnalysis.clips`:
       - `song` -> `bg-wave-vocal/25 border-wave-vocal`
       - `fragment` -> `bg-accent border-primary/60`
       - `unmatched` -> `bg-wave-gap/15 border-border`
       - `manual` -> `bg-warning/20 border-warning`
     - Disabled clips dim to `opacity-40`. Clicking any block selects its row in the segment list and seeks `AudioPlayer` to `clip.stageStart`. Live playhead vertical line tracks `PlaybackState.positionSeconds`.
   - **Editable Segment List** (synchronized below visual track):
     - Fixed alignment spines across 7 columns matching the Rust `TimelineClip` contract:
       1. `Process` (`Checkbox`, disabled on `unmatched`)
       2. `Type` (`Badge`: Full song / Fragment / Unmatched)
       3. `Stage time` (inline `RangeInput`: `mm:ss.mmm - mm:ss.mmm`, commits via `Purivox.editClip` on Enter/blur, rejects invalid format with `border-destructive` + status notice)
       4. `Source range` (inline `RangeInput`, `—` for unmatched)
       5. `Speed` (`tabular-nums`, `1.000×` or `—` when `1.0`)
       6. `Match` (`92%` or `Manual` / `—`)
       7. `Source` (truncated filename + tooltip; manual clips show trailing remove `IconButton` calling `Purivox.removeManualClip`)
     - Footer bar: `+ Add segment` (`secondary`, `sm`, inserts into first unmatched gap using `Purivox.addManualClip`) + summary readout (`stage_analysis_summary`).
3. **Live A/B Preview Deck & Telemetry Strip (`PreviewDeck.tsx` & `TelemetryStrip.tsx`)**:
   - Docked at bottom of right canvas (`border-t border-border bg-card`).
   - **A/B/Original Switcher**: `SegmentedControl` (`Live vocal` | `Backing` | `Original stage` — enabled options driven by `PlaybackState.availableTracks`). Calls `player.setActiveTrack(slot)` for instant, sample-accurate zero-latency switching at the exact same playhead position!
   - **Transport & Scrubber**:
     - Play/Pause `Button` (`primary` when loaded, glyph swap Play ↔ Pause, `Mod+P`, visible text label — no tooltip), Stop `IconButton`, interactive waveform scrub `Slider`, `tabular-nums` time readout (`01:24 / 03:45`), Volume `Slider` + mute toggle, and `Reveal in folder` `IconButton`.
   - **Output Telemetry Strip (`TelemetryStrip.tsx`)**:
     - Hidden until `IsolationResult` exists. Displays a compact 7-metric horizontal strip (`Duration`, `Sample rate`, `Channels`, `Bit depth`, `Peak`, `RMS`, `File size`) with `tabular-nums` values. If `peakDbfs > -0.3`, renders a `warning` badge next to Peak.

### 6.4 Fetch Audio Modal (`src/shared/download/DownloadDialog.tsx`)
- 640 pt `Dialog` (`title`: `Fetch audio`, `closeOnEscape` / `closeOnBackdropPress` set dynamically to `!busy()` so closing while downloading triggers cooperative `JobHandle.cancel()` and shows `Stopping…` instead of dropping a live subprocess).
- **Unified Command Bar**: `Select` (`YouTube` | `YouTube Music`, auto-disabled when `Downloads.looksLikeUrl(query)` is true) + `SearchInput` + action `Button` (auto-switches label between `Fetch` and `Search`).
- **Tabs**: `Results` | `Downloaded (N)` (with live cache filter input).
- **Lists**: Virtualized `List` rows showing Title, Credit/Channel, `tabular-nums` Duration, and File Size (in cache tab). Single-select for Stage, multi-select (`Checkbox`) for Sources. Double-click a search result to fetch; double-click a cached item to use.
- **Status & Progress**: Inline progress bar + phase message (`Downloads.fetchTrack` progress events) + `Stop` button while busy; subtle warning note if `ffmpeg` is unavailable (`Downloads.toolsAvailable()`).
- **Footer**: Left: `Open folder`, `Delete` (prompts `AlertDialog.show` with destructive `Delete` verb before calling `Downloads.forgetCached(path, true)`). Right: `Close`, primary `Use selected`.

### 6.5 Settings (`src/features/settings/SettingsPage.tsx`)
Centered `max-w-2xl` grouped settings list (flat `Card` per section with hairline row dividers, zero nested cards):
- **General**:
  - `Language` — `Select` (`简体中文`, `正體中文`, `English`, `日本語`, `한국어`). Switches immediately; updates `AppMenu` and all live bindings.
  - `Appearance` — `SegmentedControl` (`System` | `Light` | `Dark`).
- **Downloads**:
  - `Browser cookies` — `Select` (`Off` + `CookieBrowser` choices).
  - `Cookie decryption` — `Select` (`Auto` + `CookieKeyring` choices; disabled when cookies is `Off`, shown on Linux).
- **Diagnostics**:
  - `Log detail` — `Select` (`DEBUG`, `INFO`, `WARNING`, `ERROR`, `CRITICAL`).
- **Updates**:
  - `Check for new versions at startup` — `Switch`.
  - `Current version` — displays `vX.Y.Z` + `Check now` `Button` (`loading` while checking). When a newer release is found, opens `UpdateDialog` showing Markdown release notes and `Open release page` (external link) / `Later`.

---

## 7. Motion Tokens & Screen Motion Inventory

### 7.1 Motion Tokens (`src/ui/motion.ts`)

| Token | Value | Use |
|---|---|---|
| `instant` | `120ms` | Hover wash, focus ring, selection highlight |
| `fast` | `180ms` | Button press, switch thumb, popup exit, progress smoothing |
| `base` | `240ms` | Sliding tab/sidebar pill, glyph swap, dialog enter, layout animation |
| `slow` | `320ms` | Panel reveals, list wave entrance |
| `easings.enter` | `ease-out` | Entering overlays, content reveals |
| `easings.exit` | `ease-in` | Exiting overlays (always faster than enter) |
| `easings.move` | `ease-in-out` | Sliding selection pills, icon swaps |
| `easings.settle` | `cubic-bezier(0.22, 1, 0.36, 1)` | Tactile button press settle |
| `distances` | `4pt` / `8pt` / `16pt` | Label nudge / popup slide / list wave |
| `scales` | `press: 0.97` (`icon: 0.95`), `enter: 0.96` | Tactile press & overlay zoom |

### 7.2 Screen-by-Screen Motion Inventory (Required Verification Gate)

Every line below must be verified in the running app in both normal and reduced-motion (`reduceMotion()`) modes before Phase 2 is marked done.

| Screen / Surface | State Change | Tool & Tokens | Reduced Motion |
|---|---|---|---|
| **Global Controls** | Button / IconButton hover & press | Transition: hover wash `instant` `enter`; press scale `0.97` (`0.95` icon) `fast` `settle`; `nav` active icon tints `accent-foreground` | Instant color; scale `1.0` |
| **Global Controls** | ListRow / MenuItem hover & press | Transition: hover wash `instant` `enter`; press deepens wash `fast` (no scale) | Instant color |
| **Global Controls** | Checkbox check / indeterminate | Spring pop (`MOTION_SPRING.pop`, scale `0.55 → 1.0`, opacity `0.3 → 1.0`) | Instant check |
| **Global Controls** | Spinner & Skeleton loading | `createMotion({ enter: "spin" \| "glow" })` gated on `!reduceMotion()` | Static icon / static block |
| **Global Controls** | Alert callout appears | `Reveal` (`createMotion`, rise `4pt` + fade, `fast` `enter`) | Instant appear |
| **Global Overlays** | Select / Menu / Popover open & close | `popupStartingStyle` / `popupEndingStyle`: scale `0.95` + slide `4pt` from trigger, `base` `enter` / `fast` `exit`; Select trigger stays visibly open (`bg-muted/60 border-ring`) with rotating chevron (`180deg`, `fast`); transparent desktop backdrop | Instant opacity; instant chevron |
| **Global Overlays** | Dialog, CommandPalette & Toast | Dialog / CommandPalette: rise `8pt` + scale `0.97`, `base` `enter` / `fast` `exit`; Toast: slide from bottom-right, `base` | Instant |
| **App Shell** | Color mode switch (Light ↔ Dark) | GPU circular ring wave `<ThemeRingOverlay>` (`THEME_RING_SHADER`, `360ms` `MOTION_EASING.settle`, expanding from bottom-left theme toggle) + `MOTION_CLASS.theme` (`150ms`) | Instant (`reduceMotion()` skips ring) |
| **App Shell** | Active sidebar item changes | Single sliding pill (`spring`, `MOTION_SPRING.snappy`) + `GlyphSwap` on collapsed theme button | Instant jump |
| **App Shell** | Sidebar collapses / expands | `LayoutAnimation` (`base` `move`) on user toggle or breakpoint | Instant |
| **App Shell** | Section switch (Home / Studio / Settings) | Native `createMotion` directional fade + glide (`opacity: 0.45 → 1`, `translateY: ±8pt → 0`, `150ms` `MOTION_EASING.settle`, no whole-page scale) | Instant swap |
| **Home** | Drag-over dropzone & session removal | Dropzone icon lifts (`-translate-y-1 scale-105`) on drag; workflow column hover wash; `LayoutAnimation` on session removal | Instant border change |
| **Studio — Split Pane** | Inspector split handle hover & drag | Handle indicator & grip fade/tint `instant` (`100ms`); split width tracks pointer 1:1 | Instant color; 1:1 drag |
| **Studio — Inputs & Params** | Advanced DSP toggle & probe reveal | Rotating chevron (`rotate-90`, `duration-200`), `LayoutAnimation` (`fast`) + `Reveal` body; dropzone lift on drag; probe badge `Reveal` | Instant |
| **Studio — Status** | Progress bar & phase message | Bar width (`transition-all`, `fast`); `PhaseText` rises `4pt` + fades (`fast`); Progress & Cancel button `Reveal`; `00:00.000` clock `no motion` (high-freq ticks) | Instant bar/text; clock unchanged |
| **Studio — Timeline** | Analysis results & manual clip form | `Reveal` (`8pt`, `base`) on clip list arrival; `LayoutAnimation` (`fast`) + `Reveal` on manual clip form and missing sources banner; visual clip highlight & waveform track recolor `instant` | Instant appear |
| **Studio — Preview** | Play ↔ Pause & Mute ↔ Unmute toggle | `GlyphSwap` (spring scale `0.65 → 1.0` + fade, `MOTION_SPRING.pop`) | Instant icon swap |
| **Studio — Preview** | A/B/Original track switch | Segmented pill slides (`nsh/base` `Tabs` indicator); audio crossfades 3 ms | Instant jump |
| **Studio — Preview** | Playhead scrub & stereo level meter | Playhead tracks pointer/audio frame 1:1 (`no motion`); real-time Canvas stereo L/R LED `<LevelMeter>` with smooth peak-hold decay (rests at 0 when paused) | Playhead 1:1; static current peak |
| **Studio — Telemetry** | Isolation result arrives | `Reveal` (`8pt`, `base`) on telemetry strip | Instant appear |
| **Fetch Modal** | Tab switch & search loading | Tab indicator slides (`base` `move`); `Skeleton` pulse fades out as results fade in (`fast`) | Instant; static skeleton |
| **Settings** | Switch toggle & theme change | Switch thumb glides (`200ms`); smooth `MOTION_CLASS.theme` surface color transition (`300ms`) + subtle veil | Instant |

---

## 8. Keyboard Shortcuts & Accessibility Contract

All window shortcuts live in `src/shared/commands.ts` and are bound once in `src/app/shortcuts.ts` via `keymap.bind()` and mirrored in `AppMenu.ts`.

| Command | Shortcut | Scope |
|---|---|---|
| Open stage recording… | `Mod+O` | Global (switches to Studio if on Home) |
| Add song sources… | `Mod+Shift+O` | Studio |
| Fetch audio… | `Mod+D` | Studio |
| Find songs | `F5` | Studio (when stage + ≥1 source ready) |
| Isolate vocals | `Mod+Enter` | Studio (when ready & no path conflict) |
| Cancel running job / close overlay | `Esc` | Topmost overlay first, then running job |
| Play / Pause preview | `Mod+P` | Studio (when preview loaded) |
| Cycle A/B preview track | `Mod+Shift+A` | Studio (when ≥2 tracks available) |
| Toggle sidebar | `Mod+\` | Global |
| Switch section | `Mod+1` / `Mod+2` / `Mod+3` | Global (Home / Studio / Settings) |
| Open Settings | `Mod+,` | Global |

**Accessibility Invariants (Blocking)**:
- Every interactive control renders a visible `focus-visible:` ring outside its border (`ring-2 ring-ring ring-offset-1`) with room to avoid clipping.
- Every icon-only button carries a descriptive `accessibilityLabel`.
- Inline validation sets `accessibilityState={{ invalid: true }}` and `accessibilityDescribedBy` pointing to the error text; submitting an invalid form focuses the first invalid field.
- `selectable` is enabled only on copyable text (paths, error details, release notes), never on chrome, buttons, tabs, or navigation rows.
- Status is never communicated by color alone (always paired with text or an icon).

---

## 9. 5-Locale Copy & Terminology Standard

Purivox ships 5 static, bundled locales (`zh_cn`, `zh_tw`, `en_us`, `ja_jp`, `ko_kr`) migrated from `src/resources/i18n/*.ts` with zero runtime fetch drift.

- **Canonical 4-Term Product Lexicon**:
  - **Stage / live recording**: `舞台 / 现场录音` (`zh_cn`) · `舞台 / 現場錄音` (`zh_tw`) · `Stage / live recording` (`en_us`) · `ステージ / ライブ音源` (`ja_jp`) · `무대 / 라이브 녹음` (`ko_kr`)
  - **Song source**: `歌曲音源` (`zh_cn`, `zh_tw`) · `Song source` (`en_us`) · `楽曲ソース` (`ja_jp`) · `원곡 음원` (`ko_kr`)
  - **Live vocal**: `消音结果` (`zh_cn`) · `消音結果` (`zh_tw`) · `Live vocal` (`en_us`) · `ライブボーカル` (`ja_jp`) · `라이브 보컬` (`ko_kr`)
  - **Backing**: `垫音` (`zh_cn`) · `墊音` (`zh_tw`) · `Backing` (`en_us`) · `バッキング` (`ja_jp`) · `백킹` (`ko_kr`)
- **`zh_tw` Regional Fidelity**: Always Taiwanese usage (`檔案`, `取樣率`, `辨識`, `資料夾`, `位元深度`), never simplified-to-traditional character conversion.
- **Interface Copy Hygiene**:
  - English in sentence case (`Find songs`, `Isolate vocals`, `Add folder`, `Check now`).
  - Single ellipsis `…` (not `...`) on every button/menu item that opens a dialog or picker (`Browse…`, `Fetch…`, `Settings…`).
  - No trailing periods on labels, buttons, tabs, headings, or short states; complete sentences (hints, warnings, errors) take terminal punctuation.
  - Confirmation dialogs use specific outcome verbs (`Delete` / `Cancel`), never `Yes` or `OK`.
  - No redundant wrappers (`Settings` not `Settings Page`; `Song sources` not `Song Source Management`).
