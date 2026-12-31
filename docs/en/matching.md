# Source Matching, the Timeline, and Segmented Rendering

<p align="left">
  <a href="../matching.md">简体中文</a> · <strong>English</strong>
</p>

## Scope and Architectural Boundaries

The reference cancellation workflow shares a unified entry point: `run_isolation_job(job, analysis, token, progress)`, called identically by the GUI, CLI, and WebAssembly browser runtime. This document details the source matching engine: locating one or more studio reference tracks within continuous stage recordings, generating an editable timeline, and executing segmented cancellation. For the single-source whole-file path, see [Reference Cancellation](reference-removal.md).

Input audio tracks do not require manual sorting. When a track recurs across an intro, outro, or intermission, the algorithm detects multiple discrete instances. The analysis stage produces an editable timeline without mutating underlying audio; unassigned time intervals strictly retain the original live audio.

### Engine Selection Rules

The pipeline selects its processing engine based on input geometric durations:

1. **Whole-File Path**: When given a single reference track whose duration matches the recording within 1 second (`_WHOLE_RECORDING_TOLERANCE_SECONDS`) with exactly one continuous match and an unedited timeline, the engine assumes full coverage and invokes `run_reference_job` for global alignment and cancellation.
2. **Segmented Path**: When multiple clips are detected or the reference track is significantly shorter than the recording, `render_stage_job` aligns and cancels each segment individually.
3. **Fallbacks and Errors**: If a single reference yields no candidate matches, the pipeline falls back to the whole-file path. If multiple references are provided and none can be matched, or if all detected clips are unchecked, processing raises an error.
4. **Manual Edits**: If the input `analysis` contains user-confirmed or manually modified clips, the segmented engine renders the timeline as defined without automatic engine reassignment.

Evaluations demonstrate that for whole-file live recordings with global clock drift, the whole-file engine achieves $1$–$2\text{ dB}$ deeper cancellation due to unified time stretching; conversely, for isolated clips within longer recordings, the segmented path yields $2$–$4\text{ dB}$ better suppression.

```mermaid
flowchart TB
    stage["Stage/Live Recording"] --> feature["Extract Multi-Band Log-Flux Features"]
    sources["Reference Audio Tracks"] --> speed["Per-Source Global Tempo Search"]
    speed --> stretch["WSOLA Pitch-Preserving Stretch"]
    stretch --> feature
    feature --> match["Normalized Cross-Correlation & Clustering"]
    match --> song["Full Song Candidates"]
    match --> sections["Continuous Sections Across Cuts"]
    sections --> timeline
    match --> fragment["Short Fragment Scans"]
    song --> timeline["Construct Timeline"]
    fragment --> timeline
    manual["Manual Clip Additions"] --> timeline
    timeline --> review["User Inspection & Edits"]
    timeline --> unmatched["Identify Unmatched Intervals"]
    review --> engine{"Engine Selection"}
    engine -->|One Unedited Continuous Match| whole["Whole-File Path<br/>Global Alignment & Cancellation"]
    engine -->|Segmented Clips| rescale["Rescale Source Slices via Tempo"]
    rescale --> cancel["Local Delay Alignment & Cancellation"]
    cancel --> blend["50 ms Boundary Crossfade"]
    unmatched --> original["Retain Original Live Audio"]
    original --> output["Assemble Final Output"]
    blend --> output
    whole --> output
```

## Global Tempo Estimation

Stage recordings frequently suffer from subtle playback speed shifts. Because anchor matching relies on fixed sliding windows, speed mismatches prevent correlation peaks from aligning. The engine performs a global scale search before feature extraction: reference onset representations are linearly interpolated across candidate speeds and cross-correlated against the first two minutes of the live proxy signal.

The search sweeps $0.88$–$1.15$ using a two-tier grid ($0.004$ coarse step, $0.0005$ fine step). Candidates satisfying correlation, margin, minimum shift ($\ge 0.2\%$), and fine-band harmonic spectral-shape (`tonal_bands`) agreement are accepted — preventing onset flux alone from stretching a track onto a different-BPM song in a medley — followed by WSOLA time stretching. The estimated tempo ratio is stored per timeline entry and applied to source slices during rendering.

## Feature Extraction and Fingerprinting

The recording and reference tracks are downsampled to $4\text{ kHz}$ mono proxies and analyzed via STFT with $\approx 40\text{ ms}$ hop sizes. Linear magnitude spectra undergo $\log(1 + x)$ compression, half-wave difference rectification, and aggregation into $12$ logarithmically spaced frequency bands.

Each band is normalized by subtracting its sliding median, dividing by the median absolute deviation (MAD), and clipping to $[-8, 8]$. This emphasizes transient onset contours while minimizing master loudness and equalization discrepancies. The feature extraction logic is unified in `shared.dsp.log_flux_bands()`, shared with coarse alignment.

## Full Song Candidate Clustering

Up to $7$ representative anchors ($6$–$20\text{ s}$ duration) are selected per reference track. Each anchor is cross-correlated with the live recording features:

$$
s(k) = \frac{\langle \mathbf S_k, \mathbf Q\rangle}{\|\mathbf S_k\|_2\,\|\mathbf Q\|_2 + \varepsilon}
$$

Detected peaks translate to candidate start offsets in the recording. Peaks within $0.8\text{ s}$ are merged into clusters; confidence scores combine multi-anchor vote counts and average correlation scores.

Candidates undergo acoustic verification via waveform or spectral agreement before selection. When a source was only partially played on stage (a single matched section inset more than $2.5\text{ s}$ from the full-source span), its clip is trimmed to the matched range before timeline layout so unplayed halves do not create false overlaps in medleys. Cross-source overlaps are always enabled by default (no manual stacking toggle is required): every credible placement of every source remains on the timeline so medley crossfades and multi-source MR/AR pre-record cancellation run jointly, while candidates of the same source still deduplicate whenever they overlap by more than $2\text{ s}$.

After the initial pass, the matcher runs iterative residual peeling at $4\text{ kHz}$ (up to $4$ rounds, stopping on convergence): newly placed clips are subtracted from the residual proxy using a lightweight STFT scalar transfer estimate, and sources are re-matched to recover quieter or buried segments. Clips discovered in peeling rounds must pass stricter waveform ($\ge 0.07$) or harmonic/narrowband coherence verification (tonal $\ge 0.32$, or tonal $\ge 0.20$ with narrowband $\ge 0.035$) so residual noise does not produce false positives.

## Piecewise Matching Across Cuts and Insertions

One source can cover several continuous sections of a recording. `crates/purivox-dsp/src/reference_removal/segments.rs` queries the whole source with four-second windows at one-second intervals, retaining up to three positions per window. Offsets are clustered within a 0.24-second span; each candidate needs support from at least two windows, with at most 32 positions retained. The score threshold ranges from 0.12 to 0.4 according to the full-song candidate's confidence. Local first-difference waveform correlation also supplies independent matching evidence when live content masks the onset features. It must reach 0.06 to reject other songs that merely share a beat.

Dynamic programming selects a path through those positions and an unmatched state. Continuity is preferred, with a small bonus for the full-song position. Jumping to another position costs more than entering a gap, allowing recovery after stalls or insertions without jumping between similar choruses. One-second feature windows and waveform correlation refine boundaries around transitions. Automatically generated sections must last at least four seconds.

At least two recovered sections enter global selection directly as that source's placement, coexisting with overlapping placements from other sources so the renderer solves them jointly per active interval. A single recovered section trims the full-song bounds only where an unplayed head or tail exceeds $2.5\text{ s}$, preserving short intros and fade-outs. Multiple sections use segmented rendering even when the recording and source have equal durations. Unmatched ranges retain the original recording rather than becoming silence; dancebreak content absent from the source cannot be reconstructed or cancelled from that source.

A stutter in the reference can replay a passage and delay the audio that follows it. The matcher looks for adjacent copies lasting 0.10–1.8 seconds in the 4 kHz waveform and checks the stage recording on both sides of the repeat. When skipping the copy yields a stronger match, the timeline uses two adjacent clips and cancellation resumes with the new offset. The clips retain their positions on the original source timeline.

## Short Fragment Detection

To detect short quotes, intro loops, or stage interludes, a sliding $10\text{ s}$ window with a $5\text{ s}$ step scans the reference tracks, focusing on the first and last $75\text{ s}$ of the recording. Candidates undergo secondary verification via cross-correlation on first-difference $4\text{ kHz}$ waveforms.

Short fragments require a minimum duration of $\approx 5\text{ s}$ and are compared only against the same source's own clips (deduplicating overlaps $> 2\text{ s}$), so overlapping clips from other sources coexist. By default, they are enabled for cancellation and can be disabled via the timeline UI.

## Timeline Model

The analysis routine `analyze_stage(job, token, progress)` outputs a `StageAnalysis` data structure:

| Clip Kind | Description | Default Action |
|---|---|---|
| Full Song | Primary high-confidence match | Enable cancellation |
| Short Fragment | Repeated short quotation or loop | Enable cancellation |
| Unmatched | Unassigned interval | Retain live recording |
| Manual | User-defined custom clip | Enable cancellation |

Each clip record stores stage start/end times, reference source path, reference start/end times, tempo stretch ratio, confidence score, and enabled status.

In the NSH interface, `TimelineInspector` couples the visual stage waveform envelope with an editable segment table, delegating all edits to `crates/purivox-dsp/src/reference_removal/timeline.rs` (exposed through `ext/purivox-native` as `Purivox.editClip`, `Purivox.addManualClip`, and `Purivox.removeManualClip`). Range validation and invariants are enforced in Rust; invalid edits are rejected and reverted cleanly. Desktop and Web targets share the exact same contract.

### Manual Clips and Medley Edits

For medleys or rearranged live edits, automatic placement can be supplemented using "Add clip". Users edit stage boundaries and reference ranges directly. Manual clips carry a "Manual" confidence label and default to unit tempo ($1.0$).

Automatically detected clips can be unchecked but not removed, preserving an audit trail of detected segments. Manually added clips can be freely removed.

## Segmented Rendering Pipeline

Rendering is performed by `render_stage_job(job, analysis, token, progress)`:

1. **Buffer Allocation**: Allocates an output memory-mapped floating-point buffer matching the live recording duration and channels, prefilled with original audio.
2. **Slicing and Resampling**: Reads and resamples corresponding reference segments to the recording sampling rate.
3. **Tempo Stretching**: Applies WSOLA pitch-preserving stretching if the clip tempo ratio differs from $1.0$.
4. **Local Delay Tracking, Gating, and Residual Re-Alignment**: Evaluates local delay tracking. To prevent inaccurate trajectories from degrading valid timeline boundaries, the engine computes $2\times2$ direct fit residuals; alignment is adopted only if residual metrics improve upon the unaligned timeline. When an overlapping clip aligns weakly (quality $< 0.12$, including clips that would otherwise fall below the `0.08` skip threshold), the renderer temporarily cancels the strongest overlapping clip(s), re-aligns the weak clip against that residual, and adopts the higher-scoring result.
5. **Active-Set Interval Partitioning and Multi-Wave Joint Cancellation**: Instead of chaining crossfaded clips into one giant zero-padded island, the renderer partitions each contiguous overlap region at clip start/end events (snapping boundaries within $0.25\text{ s}$) into disjoint active-set intervals with up to $1\text{ s}$ of context padding. Active clips on each interval are sorted by alignment quality descending and processed in waves of up to $4$ references through the unified $D\times D$ Hermitian MIMO solver (remaining waves run on the prior wave's residual), ensuring no matched source (such as the studio original) is silently truncated.
6. **Multi-Reference MR/AR Anti-Bleed and Live-Vocal Protection**: On multi-reference blocks, local complex coherence drives two protections: extreme low-coherence reference bursts exceeding the mix (power ratio $> 2.5$, such as another broadcast's crowd cheer or ad-lib) undergo quadratic attenuation to prevent bleed, and incoherent power-envelope masking (`incoh_mix`, `incoh_res`) stays at full strength below $200\text{ Hz}$, above $4500\text{ Hz}$, and on stereo Side ($L-R$) while smoothly attenuating low-coherence vocal-band cells ($200$–$4500\text{ Hz}$). This avoids over-suppressing the target's live vocal when two singers share lyric envelopes, while preserving full coherent MIMO subtraction and `removable_power`-based reverberant tail removal (`leaked_power`).
7. **Boundary Crossfades**: Blends each interval's core span back into the output buffer with up to $50\text{ ms}$ raised-cosine crossfades.
8. **Backing Stem Generation**: If backing export is enabled, reconstructed backing stems from each wave are summed per interval and blended into the parallel backing buffer.
9. **Atomic Export**: Writes PCM WAV files atomically at the native sample rate and bit depth of the live recording.

## Failure Policies and Boundary Conditions

1. **Multi-Source Match Rejection**: If multiple reference tracks are supplied but none can be placed, or if all candidate clips are unchecked by the user, the engine raises `ValueError` and refuses to render. This prevents writing untouched audio files masquerading as successful cancellations. A source that could not be placed alongside ones that were stays listed as unidentified while the rest renders, and the timeline accepts a manual range for it. A single unplaced source falls back to whole-file processing.
2. **Onset Feature Boundaries**: Spectral flux relies heavily on percussive drum onsets. For acapella performances, ambient soundscapes, or recordings where loud crowd cheering completely masks backing rhythm onsets, correlation confidence drops. Users should verify and supplement matches using manual timeline clips.
3. **Geometric Heuristic Edge Cases**: The 1-second duration tolerance heuristic assumes an equal-length source spans the entire performance. If an unrelated track of matching length is inadvertently provided, the whole-file path is triggered; user inspection via the GUI timeline is recommended before processing.
