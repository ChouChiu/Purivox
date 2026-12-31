# Reference Cancellation Implementation

<p align="left">
  <a href="../reference-removal.md">简体中文</a> · <strong>English</strong>
</p>

## Mathematical Formulation and Problem Modeling

Let the two-channel stage or live recording be $\mathbf{y}(t)$, the studio reference track be $\mathbf{x}(t)$, and non-playback components such as live lead vocals, speech, and audience acoustic environment be $\mathbf{v}(t)$. In the Short-Time Fourier Transform (STFT) domain, the stage playback is modeled as the reference signal filtered by a time-varying, frequency-dependent $2\times2$ complex transfer matrix $\mathbf{H}(t, f)$:

$$
\mathbf{y}(t, f) \approx \mathbf{H}(t, f)\mathbf{x}(t, f) + \mathbf{v}(t, f)
$$

Cancellation operates in a two-stage cascade: first, complex subtraction removes linearly correlated playback components; second, a soft mask suppresses non-coherent leakage and transfer mismatches. Denoting the linear prediction as $\mathbf{d} = \mathbf{H}\mathbf{x}$, the first stage computes:

$$
\mathbf{e} = \mathbf{y} - \gamma\,\mathbf{d},\qquad
\lvert\mathbf{e}\rvert \leftarrow \min\bigl(\lvert\mathbf{e}\rvert,\,\lvert\mathbf{y}\rvert\bigr)
$$

The second inequality enforces an energy non-expansion constraint, guaranteeing that the linear subtraction stage cannot amplify signal magnitude. For long reverberation tails and residual delays that cannot be fully captured by the transfer matrix, residual power is regressed against predicted power to estimate leakage $\rho P_d$ (see "Leakage Estimation"), followed by a soft suppression mask:

$$
\widehat P_v = \max(P_e - \rho P_d,\, 0.05^2 P_e),\qquad
M = \sqrt{\frac{\widehat P_v}{P_e + \varepsilon}}
$$

The user strength parameter $\alpha \in [0, 1]$ interpolates linearly on the complex spectrogram:

$$
\mathbf{s} = \mathbf{y} + \alpha\,(M\mathbf{e} - \mathbf{y})
$$

When $\alpha = 0$, the output equals the unedited input $\mathbf{y}$, ensuring smooth and monotonic strength adjustment.

Complex linear subtraction relies on least-squares orthogonal projection: the estimated prediction $\mathbf{d}$ lies within the reference subspace $\mathrm{span}(\mathbf{x})$. For elements present in the studio reference but absent from the live mix (such as album-exclusive backing vocals or modified lyrics), cross-covariance expectations satisfy $\mathbb{E}[y\overline{x_j}] \approx 0$. Consequently, transfer coefficients $h$ and predictions $d$ vanish, preventing artificial artifact injection.

### Applicable Boundaries and Physical Constraints

Reference cancellation relies strictly on acoustic coherence between the live recording and the reference track. Several physical factors naturally constrain cancellation depth:
1. **Acoustic Environment and Non-Linearities**: Severe venue reverberation (exceeding analysis window lengths) and PA system non-linear distortion (speaker clipping, power amp saturation) introduce harmonic content absent from the reference, which cannot be eliminated through linear transfer modeling;
2. **Arrangement and Performance Variations**: Live musical alterations (chords, transposed keys, varied drum patterns, or rearranged structures) cause coherence to collapse;
3. **Pickup Artifacts**: Microphone movement and comb-filtering fluctuations degrade local transfer estimation accuracy.

## Processing Pipeline

```mermaid
flowchart LR
    mix["Live Recording"] --> read["Dual-Channel Loading"]
    ref["Reference Audio"] --> read
    read --> rate["Sample Rate Alignment (rubato)"]
    rate --> tempo["Global Tempo Estimation & WSOLA"]
    tempo --> enabled{"Auto Alignment?"}
    enabled -->|Yes| coarse["Multi-Band Flux / GCC-PHAT<br/>Coarse Time Alignment"]
    coarse --> drift["Local Clock-Drift Tracking"]
    drift --> warp["Lanczos Time Resampling"]
    enabled -->|No| mask["Complex Transfer Estimation<br/>Coherent Cancellation + Mask"]
    warp --> mask
    mask --> protect["Peak Protection & Limiting"]
    protect --> output["PCM WAV Export<br/>Native Recording Spec"]
```

## Time and Speed Alignment

### Global Tempo Estimation and Time Stretching

Live recordings and redistributed media frequently exhibit subtle playback speed differences (typically within $\pm 15\%$ while preserving original pitch). Because local clock-drift tracking is constrained to a maximum correction rate of $20\text{ ms/s}$ ($2\text{ ms}$ per $0.1\text{ s}$ step), persistent speed disparities prevent coarse cross-correlation from finding a reliable peak.

The global search procedure operates as follows:
1. **Downsampled Proxy**: Downsamples signals to a $4\text{ kHz}$ mono proxy to reduce correlation overhead.
2. **Feature Interpolation Correlation**: Extracts multi-band log spectral flux from the reference, linearly interpolates feature timestamps across candidate speeds, and computes normalized cross-correlation against the first two minutes of the live proxy. Interpolating features rather than resampling audio reduces search duration from $\sim 2.4\text{ s}$ to $0.23\text{ s}$.
3. **Two-Tier Grid Search**: Performs a coarse search across $0.88$–$1.15$ with a step of $0.004$, followed by refinement in a $\pm 0.0005$ neighborhood around the candidate peak.
4. **Acceptance Thresholds**: A candidate speed is accepted only if: correlation score $\ge 0.25$, score exceeds non-neighborhood peaks by $\ge 10\%$, score exceeds unit speed ($1.0$) by $\ge 0.04$, and tempo deviation is $\ge 0.2\%$. These constraints prevent false corrections on non-stretched material.
5. **WSOLA Time Stretching**: Stretches the reference audio via Waveform Similarity Overlap-Add (WSOLA). Each frame searches within a nominal $\pm 7.5\text{ ms}$ range for maximum waveform continuity, windowed with a $64\text{ ms}$ Hann window at $50\%$ overlap. Channels share identical offsets to preserve inter-channel phase coherence. WSOLA preserves transient definition better than traditional phase vocoders, avoiding transient dispersion and coherence loss.

Tempo search and WSOLA stretching are implemented in pure Rust under `crates/purivox-dsp/src/reference_removal/dsp/rate.rs` and `crates/purivox-dsp/src/reference_removal/dsp/stretch.rs`, requiring no external native shared libraries and guaranteeing identical results across desktop, CLI, and Web targets.

### Coarse Delay Alignment

To handle differences between direct sound and live acoustic pickup, the system extracts $12$-band log-flux onset representations (`shared.dsp.log_flux_bands()`), searching for prominent correlation peaks within an overlap window of up to $60\text{ s}$. If band energy is flat or onset features lack confidence, alignment falls back to GCC-PHAT and standard cross-correlation:

$$
R_{\mathrm{PHAT}}(\tau) = \mathcal{F}^{-1}\!\left(\frac{Y(f)\,\overline{X(f)}}{\lvert Y(f)\,\overline{X(f)}\rvert + \varepsilon}\right)
$$

The initial search operates within a narrow window and expands up to $20\text{ s}$ if a peak approaches the boundary.

### Local Clock-Drift Tracking

Oscillator inaccuracies across recording hardware introduce time-accumulated drift. The tracker uses a $16\text{ kHz}$ proxy to estimate local time delays every $0.1\text{ s}$, bounding frame-to-frame delta transitions. Low-coherence frames extrapolate prior trajectory predictions, smoothed with a 3-point median filter to suppress spurious jumps.

That search stays on the $16\text{ kHz}$ grid and only has to find the correlation peak; the delay trajectory $d(t)$ the warp follows is fitted to the peaks' sub-sample positions instead. Each window records its peak by parabolic interpolation, weighted by the square of its correlation, and a Gaussian local-linear regression $3\text{ s}$ wide runs through them with three bisquare reweighting passes, as in LOWESS, which drop windows of tonal content that locked onto a neighbouring periodic peak. Two device clocks apart by tens of ppm move the delay by a fraction of a proxy sample per second, which the grid can only follow in whole steps, while above $4\text{ kHz}$ one proxy sample of delay error is already most of a cycle; a single window's sub-sample refinement is noisy on its own, and the fit averages that noise away. The coarse estimate is up to one feature hop out, and the slew limit makes the grid catch up over about the first second while the windows already see the right peak, so the fitted trajectory covers the opening as well. Its two ends extend along the local slope, and a stretch with no trusted window keeps the grid track.

The $0.1\text{ s}$ correlation windows fail in two situations: when the live vocal and the crowd bury the playback, and when the playback reaches the microphone over two paths (a fancam two PA arrays apart heard it twice, about $8\text{ ms}$ apart and inverted). The window peaks then hop between the two arrivals or wander off both, and every hop is a phase jump the per-bin transfer has to re-learn. One complex gain per bin describes both arrivals at once as long as they share its analysis window, so what the canceller needs is a delay that holds still between them.

Alignment therefore builds a second candidate, a straight line (a constant offset plus a clock drift). It takes a $6\text{ s}$ excerpt about every $10\text{ s}$, at most twelve. Each excerpt searches $\pm 48\text{ ms}$ around the track in steps of about $4\text{ ms}$ for the delay with the best narrowband score, refines it with a parabola, and the line is fitted through those delays with bisquare weights. The narrowband score is the share of the mixture power that one complex gain per bin explains on the proxy over a $32\text{ ms}$ STFT, taken as the median over the excerpts. It measures exactly what the canceller can take: a constant delay error inside the analysis window costs only a phase ramp, and only a delay that moves inside the window costs coherence. The scoring window is shorter than the canceller's, which is at least ~$46\text{ ms}$, so the score also prefers the delay that centres two arrivals in it. The track and the line are scored the same way, and the line replaces the track only when it scores 2% plus 0.002 higher; real clock drift and the whole-file path are still the track's job.

The segmented render uses the same narrowband score to decide between drift alignment and the matcher's position. A broadband time-domain 2×2 fit can barely tell either failure apart.

The delay trajectory resamples the reference signal:

$$
x_{\mathrm{aligned}}(t) = x\bigl(t - d(t)\bigr)
$$

Fractional interpolation employs a radius-3 Lanczos kernel precomputed over $8192$ phases (quantization noise below $-80\text{ dBFS}$). Sliding energy windows use prefix sums to reduce window computation from $O(N \cdot M)$ to $O(N)$.

### Local Stutters in the Reference Vocal

When the reference vocal briefly repeats over continuous accompaniment, cancellation first uses the existing alignment. The residual is searched for offsets of 0.10–1.8 seconds. A local shift requires waveform evidence of repetition in the source, a stronger match to the residual at that offset, and support for the original alignment on both sides. The verified span is fitted jointly against the original reference and the shifted mid signal. Short fades blend it into the original result, and the backing export uses the joint estimate over the same span. Recovery depends on finding a waveform in the reference that matches the stage residual.

## Coherent Cancellation and Complex Transfer Estimation

The default STFT window adapts to the sampling rate, targeting $\approx 46\text{ ms}$ power-of-two lengths ($512$–$4096$ points) with a $75\%$ overlap ($1/4$ hop).

A capture far from the PA, such as a fancam at an open-air venue, hears the playback through a room whose early reflections run past the default window, and every reflection outside it is backing the per-bin transfer cannot describe. A capture close to the playback gains no reach from a longer window and only halves the frames the transfer is fitted over. The two show in the adjusted coherence the canceller relies on, so before each call the share of the mixture power the reference explains (the $\gamma^2_{\text{adj}}$ below) is measured at the default window and at twice its length over at most three $8\text{ s}$ excerpts, and the long window is taken only when it explains 0.003 more. One window serves the whole call, because two blocks crossfaded across a seam must come from the same analysis. At each frequency bin, the normal equations are formed from smoothed reference covariance matrices and cross-power vectors:

$$
R h = c
$$

Where:
- $R_{jk} = \mathbb{E}[x_k \overline{x_j}]$ represents the regularized reference covariance matrix;
- $c_j = \mathbb{E}[y \overline{x_j}]$ represents the cross-power spectrum.

The system builds lower triangular systems solved via bin-vectorized $LDL^H$ decomposition, bounding total channel gain at $2.0$ ($+6\text{ dB}$). The bound is aimed at gains fitted on weak evidence, not at how loud either file was mastered: when the recording's overall level is above the source's (a quiet master, a phone's automatic gain, a PA run hot), the source is first brought up to the recording's level by the ratio of their RMS over the whole call, never down, and the backing track's gain bound follows the same level.

### Multiple Coherence and Shrinkage Estimation

At the least-squares optimum, $\mathbb{E}[|Hx|^2] = h^H c$. Multiple coherence is extracted directly from the solution:

$$
\gamma^2 = \frac{\mathrm{Re}\,(h^H c)}{P_y + \varepsilon}
$$

To compensate for finite-sample degrees-of-freedom overestimation, the effective sample size $N_{\text{eff}}$ yields adjusted coherence:

$$
N_{\text{eff}} = \max\Bigl(W \cdot \tfrac{\text{hop}}{n_{\text{fft}}} \cdot 1.5,\; p + 2\Bigr),\qquad
\gamma^2_{\text{adj}} = 1 - (1 - \gamma^2)\frac{N_{\text{eff}}}{N_{\text{eff}} - p}
$$

Where $W$ is the smoothing window length in frames and $p$ is system order. Minimizing expected mean-squared error yields the shrinkage scalar $\gamma$:

$$
\gamma = \frac{\gamma^2_{\text{adj}}}{\gamma^2_{\text{adj}} + \frac{p}{N_{\text{eff}}}\bigl(1 - \gamma^2_{\text{adj}}\bigr) + \varepsilon}
$$

When the reference is uncorrelated, $\gamma \to 0$ and the linear stage bypasses the input signal unchanged. When IRLS robust weights are active, each time-frequency cell scales its effective observations by Kish's factor $S_1^2 / S_2$ so down-weighted live vocal bursts do not inflate degrees of freedom.

### Role-Decoupled, Multi-Scale Adaptive Windows

Time-averaging windows are decoupled by physical role instead of sharing one `sigma` length: Pass 1 robust weights use a fixed 1.5 s window to track vocal phrases; reverberant leakage and incoherent/side power regressions use at least 6.0 s (avoiding fitting a 2 s `T_60` tail inside a 1 s window); reconstructed backing gain smoothing uses 2.0 s; and the FFT-size probe uses 4.0 s.

In the default automatic mode (`sigma = auto` / `0`), the complex transfer matrix $H(t, f)$ scales each base window smoothly across log-frequency from 1.5× at low frequencies ($\le 200\text{ Hz}$, slow phase drift) to 0.5× at high frequencies ($\ge 8\text{ kHz}$, rapid phase rotation). Three scales (**10 s / 3 s / 1 s**) are evaluated and hierarchically soft-blended from slow to fast per time-frequency cell using an FPE-penalized weighted local residual score over a shared 0.5 s comparison window, keeping stationary and vocal-heavy passages on the low-variance slow estimate while tracking sudden mic motion or phase shifts quickly. The CLI retains `--sigma 1|3|8|16` as an explicit override.

Diagonal regularization thresholds are bounded below by median spectral energy to prevent unstable amplification during quiet reference passages.

### Leakage Estimation

Residual power $P_e$ is regressed against predicted power $P_d$ with an intercept to account for reverberant and acoustic mismatch leakage:

$$
P_e \approx \rho(f, n)\,P_d(f, n) + c(f, n)
$$

Here, $\rho P_d$ captures residual playback fluctuations while $c$ accounts for steady-state live program material. The regression slope $\rho$ is thresholded and bounded by residual power to drive soft residual attenuation.

A venue keeps ringing after the playback that excited it, and that tail lies past the analysis window the transfer can describe. Regressed only against the same cell's $P_d$, it follows nothing there and lands in the intercept $c$, the part kept as live. Its power is the earlier frames' decaying exponentially, so the regression also tries $P_d$ run through that decay:

$$
T_a(f, n) = P_d(f, n) + a\,T_a(f, n - 1),\qquad a = 10^{-6\,\mathrm{hop}/T_{60}}
$$

with $T_{60}$ at three candidates, $0.4$, $1$ and $2\text{ s}$. Each cell keeps whichever of the same-frame fit and the three tail fits has the highest adjusted correlation, so content without a tail is still explained by the same-frame fit. All four regressions share the residual side's local mean and variance.

### Incoherent Power Path

Where phase correlation is weak, parallel regressions estimate source power and amplitude envelopes:

$$
P_y \approx g(f, n)\,P_x + c(f, n)
$$

The amplitude path fits $\sqrt{P_y} \approx a\sqrt{P_x}+b$ over the same statistical context, then squares the predicted amplitude $a\sqrt{P_x}$ to estimate power. This reduces the influence of loud transients and describes amplitude relationships retained when electronic sounds, modulation effects, or the capture chain decorrelate phase. Both regressions retain an intercept and remove only the part that follows the source. Each estimate is gated by its adjusted correlation before taking the larger credible power. Similar amplitude does not establish identical content; effects absent from the source and independent live vocals remain a limitation.

With gain constrained to $g \ge 0$. Incoherent attenuation is capped by `_INCOHERENT_MAX_SHARE` and filtered across time (`_MASK_POWER_SMOOTH`) to prevent musical noise artifacts.

### Difference (L-R) Masking

A live vocal is usually one centre image on stage, while the playback arrives over a wide stereo
PA carrying difference content the voice does not have. The residual's mid and side can therefore
be masked separately: the mid keeps the shared mask described above, and the difference channel
gets one supported only by its own evidence:

$$
M_\text{side} = \sqrt{\frac{\max(P_{e,\text{side}} - \rho_\text{side}P_{d,\text{side}},\ 0.05^2P_{e,\text{side}})}{P_{e,\text{side}} + \varepsilon}}
$$

where the residual side power is $P_{e,\text{side}} = |E_L - E_R|^2$ and the source side power is
the same difference over the reference. The slope and its confidence come from the same
intercept-carrying power regression and adjusted-correlation gate as every other power fit. The
side mask only ever acts where it is stricter than the shared one, so a channel it has no evidence
about comes out bit for bit as it did before. Each mask acts in its own basis before the two are
rotated back: applying one side gain to both L and R is a mid gain, and it takes the live vocal
with it.

This is the Hafler matrix ($M = (L+R)/2$, $S = (L-R)/2$) used for vocal isolation, and the same
mid/side reasoning behind centre/side processors such as Phamtom Center. Here it acts at the
residual soft-mask stage, after the coherent subtraction: measured, it buys 0.1-1.0 dB of extra
cancellation depth on the clock drift and hall scenes for about 1.7% more processing time.

### Literature and Industry Comparisons

- **Adaptive Filtering & Spectral Subtraction**: Gorlow, Ramona, and Pachet's study on [accompaniment removal in live solos](https://arxiv.org/abs/1611.08905) compares adaptive filtering and subband Wiener filtering. Purivox adopts STFT complex subtraction coupled with adjusted coherence masking.
- **Spectral Subtraction Foundations**: Boll's [classic spectral subtraction paper](https://doi.org/10.1109/TASSP.1979.1163209) addresses musical noise; here, nonlinear subtraction is applied exclusively to post-linear residuals.
- **Echo Cancellation Parallels**: The tiered structure mirrors WebRTC AEC3 (delay estimation, linear cancellation, residual suppression), formulated in batch frequency-domain least-squares for parallel processing.

## Specification Integrity and Verification

Outputs undergo finite-value sanity checks and dynamic peak protection. Exported PCM WAV files match input sampling rates and format bit depths (16-bit for 8/16-bit inputs; 24-bit for float, lossy, or wider inputs).

Automated tests in `crates/purivox-dsp` verify delay offsets, drift tracking, tempo criteria, phase inversions, room transfer responses, uncorrelated reference immunity, and chunk boundary transitions. The CLI command `purivox eval` measures cancellation depth and waveform fidelity across synthetic test scenes, while `purivox bench` reports phase-by-phase wall time and peak RSS.

### Synthetic Regression Baseline

Measured with `purivox eval` (`strength=100%, sigma=3`) and `purivox bench` (180 s 44.1 kHz stereo, `sigma=3, strength=75, align=true`) as regression evidence only:

| Evaluation Scene (`purivox eval`) | Rust (`purivox-dsp`) | Legacy Python Baseline |
|---|---:|---:|
| `room_25ms` | 13.82 dB · fidelity 0.9813 | 12.68 dB · fidelity 0.9810 |
| `room_60ms` | 9.11 dB · fidelity 0.9805 | — |
| `room_250ms` | 7.96 dB · fidelity 0.9460 | 6.30 dB · fidelity 0.9262 |
| `phase_correlated_stereo` | 22.18 dB · fidelity 0.9791 | 22.18 dB · fidelity 0.9837 |
| `hot_playback_12db` | 22.12 dB · fidelity 0.9791 | 22.18 dB · fidelity 0.9837 |
| `unrelated_reference` | preserved 0.999996 | preserved 1.0000 |
| `offset_50ms_align` | align corr 1.000000 | — |

| Benchmark (`purivox bench`, 180 s) | Rust | Legacy Python (NumPy/SciPy) | Speedup |
|---|---:|---:|---:|
| `processing` (core DSP) | **2.129 s** | 4.864 s | **2.28×** |
| `analyzing_output` | **0.002 s** | 0.009 s | **4.50×** |
| **TOTAL (end-to-end)** | **3.511 s** | 6.028 s | **1.72×** (**>20×** vs Pyodide/WASM) |

## Export Stem Modes and Non-Additive Trade-Offs

The pipeline supports two output stems:

1. **Isolated Live Vocal**: Direct result of coherent subtraction and residual masking.
2. **Reconstructed Backing**: Synthesized from the studio reference through estimated transfer gains:

$$
g(f, n) = \sqrt{\frac{\widehat P_b(f, n)}{P_x(f, n)}}
$$

Smoothed gains modulate the reference spectrogram, producing a backing track that mirrors stage acoustic frequency response and levels while retaining studio transient fidelity. When exporting both stems, backing tracks receive a `_backing` suffix.

### Non-Additive Reconstruction Note

Importantly: **isolated live vocal stems and reconstructed backing stems do not sum back to the original recording**. This non-additive behavior arises because:
- The reconstructed backing stem is re-synthesized from the clean studio reference and excludes stage reverberation, room reflections, and ambient noise;
- The vocal stem undergoes nonlinear residual soft-masking.

This is an intentional engineering trade-off that prioritizes delivering a clean, studio-grade backing track over strict additive mathematical decomposition. In unassigned timeline intervals where no reference match exists, the backing track outputs pure silence.
