import { Canvas, cleanup, Scroll, signal, Text, token, View } from "nsh";
import type { TimelineClip, WaveformPeaks } from "../../../shared/audio/types";
import { basename, formatClock } from "../../../shared/format";
import { t } from "../../../shared/i18n";
import { setWaveformCompare, waveformCompare } from "../../../shared/store";
import {
	Badge,
	Button,
	cx,
	FOCUS_RING,
	IconButton,
	MOTION_CLASS,
	Tooltip,
} from "../../../ui";
import { studioStore } from "../state/studioStore";

const ZOOM_LEVELS = [1, 2, 4, 8] as const;
const MAX_RENDER_BARS = 600;
const WAVEFORM_MAX_BAR_HEIGHT = 86;

interface EnvelopeBar {
	peakPt: number;
	rmsPt: number;
}

function clipOverlayClass(clip: TimelineClip, selected: boolean): string {
	let base =
		"bg-wave-gap/10 border-border/70 hover:bg-wave-gap/20 active:bg-wave-gap/25";
	if (clip.manual) {
		base =
			"bg-warning/20 border-warning hover:bg-warning/30 active:bg-warning/35";
	} else if (clip.kind === "song") {
		base =
			"bg-wave-vocal/20 border-wave-vocal hover:bg-wave-vocal/30 active:bg-wave-vocal/35";
	} else if (clip.kind === "fragment") {
		base = "bg-info/20 border-info/70 hover:bg-info/30 active:bg-info/35";
	}
	return cx(
		"h-full w-full min-h-0 justify-start overflow-hidden rounded-(--radius-inset) border px-1.5 py-1",
		MOTION_CLASS.hover,
		FOCUS_RING,
		base,
		!clip.enabled && clip.kind !== "unmatched" ? "opacity-40" : "",
		selected ? "ring-2 ring-ring" : "",
	);
}

function clipAccessibleName(clip: TimelineClip, index: number): string {
	const name = clip.source ? basename(clip.source) : t("stage_unmatched_label");
	return `${index + 1}. ${name} (${formatClock(clip.stageStart)} - ${formatClock(clip.stageEnd)})`;
}

const envelopeCache = new WeakMap<WaveformPeaks, Map<number, EnvelopeBar[]>>();

function sampleEnvelope(
	peaks: WaveformPeaks | null,
	targetBars: number,
): EnvelopeBar[] {
	if (!peaks || peaks.maxs.length === 0) return [];
	const len = peaks.maxs.length;
	const count = Math.min(len, Math.max(48, targetBars));
	let byCount = envelopeCache.get(peaks);
	const cached = byCount?.get(count);
	if (cached) return cached;

	const raw: { peak: number; rms: number }[] = [];
	let maxPeak = 0;

	for (let i = 0; i < count; i++) {
		const start = Math.floor((i * len) / count);
		const end = Math.min(
			len,
			Math.max(start + 1, Math.floor(((i + 1) * len) / count)),
		);
		let peak = 0;
		let rmsSqSum = 0;
		let rmsCount = 0;
		for (let j = start; j < end; j++) {
			const mag = Math.max(
				Math.abs(peaks.mins[j] ?? 0),
				Math.abs(peaks.maxs[j] ?? 0),
			);
			if (mag > peak) peak = mag;
			const r = peaks.rms?.[j];
			if (typeof r === "number" && Number.isFinite(r)) {
				rmsSqSum += r * r;
				rmsCount += 1;
			}
		}
		if (peak > maxPeak) maxPeak = peak;
		const rms = rmsCount > 0 ? Math.sqrt(rmsSqSum / rmsCount) : peak * 0.55;
		raw.push({ peak, rms });
	}

	const norm = maxPeak > 0.02 ? 1 / maxPeak : 1;
	const result = raw.map(({ peak, rms }) => {
		const pNorm = Math.min(1, peak * norm);
		const rNorm = Math.min(pNorm, rms * norm);
		const pCurved = pNorm > 0 ? pNorm ** 0.82 : 0;
		const rCurved = rNorm > 0 ? rNorm ** 0.82 : 0;
		return {
			peakPt: Math.max(
				4,
				Math.min(
					WAVEFORM_MAX_BAR_HEIGHT,
					Math.round(pCurved * WAVEFORM_MAX_BAR_HEIGHT),
				),
			),
			rmsPt: Math.max(
				2,
				Math.min(
					WAVEFORM_MAX_BAR_HEIGHT,
					Math.round(rCurved * WAVEFORM_MAX_BAR_HEIGHT),
				),
			),
		};
	});

	if (!byCount) {
		byCount = new Map();
		envelopeCache.set(peaks, byCount);
	}
	if (byCount.size > 8) {
		byCount.clear();
	}
	byCount.set(count, result);
	return result;
}

/**
 * Studio-grade dual-layer (Peak + RMS) waveform canvas up to 600 buckets,
 * with active-track recoloring, ghost stage comparison overlay, click-and-drag scrub,
 * Shift+drag loop selection, time ruler, and clip block overlays.
 */
export function WaveformCanvas() {
	const zoomIdx = signal(0);
	const viewportWidth = signal(0);
	const hoverPct = signal<number | null>(null);
	const dragMode = signal<"seek" | "loop" | null>(null);
	const loopAnchorSec = signal<number | null>(null);

	const zoom = () => ZOOM_LEVELS[zoomIdx()];
	const zoomOut = () => zoomIdx.set(Math.max(0, zoomIdx() - 1));
	const zoomIn = () =>
		zoomIdx.set(Math.min(ZOOM_LEVELS.length - 1, zoomIdx() + 1));
	const zoomFit = () => zoomIdx.set(0);

	studioStore.registerWaveformZoomHandler((delta) => {
		if (delta > 0) zoomIn();
		else zoomOut();
	});
	cleanup(() => studioStore.registerWaveformZoomHandler(null));

	const totalDuration = (): number => {
		const fromAnalysis = studioStore.analysis()?.durationSeconds ?? 0;
		if (fromAnalysis > 0) return fromAnalysis;
		const fromWave = studioStore.stageWaveform()?.durationSeconds ?? 0;
		if (fromWave > 0) return fromWave;
		return studioStore.stageProbe()?.durationSeconds ?? 0;
	};

	const trackWidthPx = (): number => {
		const base = Math.max(240, viewportWidth());
		return Math.round(base * zoom());
	};

	const activeTrackWaveform = (): WaveformPeaks | null => {
		const slot = studioStore.activeTrack();
		if (slot === "vocal" && studioStore.vocalWaveform()) {
			return studioStore.vocalWaveform();
		}
		if (slot === "backing" && studioStore.backingWaveform()) {
			return studioStore.backingWaveform();
		}
		return studioStore.stageWaveform();
	};

	const canCompareGhost = (): boolean => {
		const active = activeTrackWaveform();
		const stage = studioStore.stageWaveform();
		return (
			studioStore.activeTrack() !== "stage" &&
			stage !== null &&
			active !== null &&
			active !== stage
		);
	};

	const activeWaveColorToken = ():
		| "wave-vocal"
		| "wave-backing"
		| "wave-stage" => {
		const slot = studioStore.activeTrack();
		if (slot === "backing") return "wave-backing";
		if (slot === "stage" && studioStore.lastResult() !== null) {
			return "wave-stage";
		}
		return "wave-vocal";
	};

	const rulerTicks = (): { id: number; leftPct: number; label: string }[] => {
		const dur = totalDuration();
		if (dur <= 0) return [];
		const tickCount = Math.min(24, Math.max(4, 4 * zoom()));
		const ticks: { id: number; leftPct: number; label: string }[] = [];
		for (let i = 0; i <= tickCount; i++) {
			const frac = i / tickCount;
			ticks.push({
				id: i,
				leftPct: frac * 100,
				label: formatClock(dur * frac),
			});
		}
		return ticks;
	};

	const indexedClips = (): { index: number; clip: TimelineClip }[] =>
		studioStore.clips().map((clip, index) => ({ index, clip }));

	const playheadPct = (): number => {
		const dur = totalDuration();
		if (dur <= 0) return 0;
		return Math.max(
			0,
			Math.min(100, (studioStore.positionSeconds() / dur) * 100),
		);
	};

	const hoverSeconds = (): number | null => {
		const pct = hoverPct();
		const dur = totalDuration();
		if (pct === null || dur <= 0) return null;
		return (pct / 100) * dur;
	};

	const loopBoundsPct = (): { leftPct: number; widthPct: number } | null => {
		if (!studioStore.loopEnabled()) return null;
		const range = studioStore.loopRange();
		const dur = totalDuration();
		if (!range || dur <= 0 || range[1] <= range[0]) return null;
		const leftPct = Math.max(0, Math.min(100, (range[0] / dur) * 100));
		const rightPct = Math.max(leftPct, Math.min(100, (range[1] / dur) * 100));
		return { leftPct, widthPct: Math.max(0.5, rightPct - leftPct) };
	};

	const pctFromPointerX = (x: number): number => {
		const width = trackWidthPx();
		if (width <= 0) return 0;
		return Math.max(0, Math.min(100, (x / width) * 100));
	};

	const secondsFromPointerX = (x: number): number => {
		const dur = totalDuration();
		if (dur <= 0) return 0;
		return (pctFromPointerX(x) / 100) * dur;
	};

	return (
		<If when={totalDuration() > 0 || studioStore.clips().length > 0}>
			<View class="gap-1.5">
				{/* Toolbar: label, live hover timecode, compare toggle, and zoom controls */}
				<View class="flex-row flex-wrap items-center justify-between gap-2">
					<View class="flex-row items-center gap-2">
						<Text class="text-xs font-medium text-muted-foreground">
							{t("timeline_waveform_label")}
						</Text>
						<If
							when={hoverSeconds() !== null}
							else={
								<If when={studioStore.playerLoaded()}>
									<Text class="text-xs text-muted-foreground">
										{t("waveform_drag_hint")}
									</Text>
								</If>
							}
						>
							<Badge
								label={formatClock(hoverSeconds() ?? 0, true)}
								variant="neutral"
								mono
							/>
						</If>
					</View>

					<View class="flex-row items-center gap-1">
						<If when={canCompareGhost()}>
							<Button
								variant={waveformCompare() ? "secondary" : "ghost"}
								size="xs"
								icon="eye"
								label={t("waveform_compare")}
								selected={waveformCompare()}
								testID="studio-waveform-compare-btn"
								onPress={() => setWaveformCompare(!waveformCompare())}
							/>
						</If>
						<If when={zoomIdx() > 0}>
							<Button
								variant="ghost"
								size="xs"
								icon="maximize-2"
								label={t("timeline_zoom_fit")}
								testID="studio-waveform-zoom-fit"
								onPress={zoomFit}
							/>
						</If>
						<IconButton
							icon="zoom-out"
							size="xs"
							variant="ghost"
							disabled={zoomIdx() === 0}
							accessibilityLabel={`${t("timeline_zoom")} -`}
							tooltip={<Tooltip label={`${t("timeline_zoom")} -`} />}
							testID="studio-waveform-zoom-out"
							onPress={zoomOut}
						/>
						<Badge label={`${zoom()}×`} variant="neutral" mono />
						<IconButton
							icon="zoom-in"
							size="xs"
							variant="ghost"
							disabled={zoomIdx() === ZOOM_LEVELS.length - 1}
							accessibilityLabel={`${t("timeline_zoom")} +`}
							tooltip={<Tooltip label={`${t("timeline_zoom")} +`} />}
							testID="studio-waveform-zoom-in"
							onPress={zoomIn}
						/>
					</View>
				</View>

				{/* Horizontally scrollable zoomed waveform + ruler container */}
				<View
					class="w-full overflow-hidden rounded-(--radius) border border-border bg-well"
					onLayout={(e) => {
						if (e.bounds.size.width > 0) viewportWidth.set(e.bounds.size.width);
					}}
				>
					<Scroll horizontal class="w-full">
						<View
							style={
								viewportWidth() > 0
									? { width: trackWidthPx() }
									: { width: "100%" }
							}
						>
							{/* Time ruler */}
							<If when={rulerTicks().length > 0}>
								<View class="relative h-5 w-full border-b border-border/70 bg-card/75">
									<Each of={rulerTicks()} key={(tick) => tick.id}>
										{(tick) => (
											<View
												class="absolute inset-y-0 flex-row items-center"
												style={{ left: `${tick().leftPct}%` }}
											>
												<View class="h-2 w-px bg-border" />
												<If when={tick().leftPct < 94}>
													<Text class="pl-1 text-xs tabular-nums text-muted-foreground">
														{tick().label}
													</Text>
												</If>
											</View>
										)}
									</Each>
								</View>
							</If>

							{/* Dual-layer waveform + clip blocks + interactive scrub / loop selection */}
							<View
								accessibilityLabel={t("timeline_waveform_label")}
								testID="studio-timeline-bar"
								class="relative h-24 w-full"
								onPressDown={(e) => {
									if (!studioStore.playerLoaded() || totalDuration() <= 0)
										return;
									const sec = secondsFromPointerX(e.position.x);
									if (e.modifiers.shift) {
										dragMode.set("loop");
										loopAnchorSec.set(sec);
									} else {
										dragMode.set("seek");
										studioStore.seekPreview(sec);
									}
								}}
								onMouseMove={(e) => {
									hoverPct.set(pctFromPointerX(e.position.x));
									const mode = dragMode();
									if (!mode || !studioStore.playerLoaded()) return;
									const sec = secondsFromPointerX(e.position.x);
									if (mode === "seek") {
										studioStore.seekPreview(sec);
									} else if (mode === "loop") {
										const anchor = loopAnchorSec() ?? sec;
										const lo = Math.min(anchor, sec);
										const hi = Math.max(anchor, sec);
										if (hi - lo >= 0.25) {
											studioStore.setLoopEnabled(true, [lo, hi]);
										}
									}
								}}
								onMouseLeave={() => {
									hoverPct.set(null);
									dragMode.set(null);
								}}
								onMouseUp={(e) => {
									const mode = dragMode();
									dragMode.set(null);
									if (!studioStore.playerLoaded() || totalDuration() <= 0)
										return;
									const sec = secondsFromPointerX(e.position.x);
									if (mode === "loop") {
										const anchor = loopAnchorSec() ?? sec;
										const lo = Math.min(anchor, sec);
										const hi = Math.max(anchor, sec);
										if (hi - lo >= 0.25) {
											studioStore.setLoopEnabled(true, [lo, hi]);
										}
										loopAnchorSec.set(null);
									} else {
										studioStore.seekPreview(sec);
									}
								}}
							>
								{/* Mirrored Peak + RMS waveform drawn natively on Canvas */}
								<Canvas
									class="pointer-events-none h-24 w-full"
									draw={(ctx, size) => {
										const width = size.width;
										const height = size.height;
										if (width <= 0 || height <= 0) return;

										const midY = height / 2;
										ctx.fillStyle = token("border");
										ctx.globalAlpha = 0.65;
										ctx.fillRect(0, midY - 0.5, width, 1);

										const padX = 4;
										const usableW = Math.max(1, width - padX * 2);
										const targetBars = Math.min(
											MAX_RENDER_BARS,
											Math.max(80, Math.floor(usableW / 3)),
										);

										// Ghost original stage overlay for visual before/after comparison
										if (waveformCompare() && canCompareGhost()) {
											const ghostBars = sampleEnvelope(
												studioStore.stageWaveform(),
												targetBars,
											);
											if (ghostBars.length > 0) {
												const gStep = usableW / ghostBars.length;
												const gW = Math.max(1.2, Math.min(3.5, gStep * 0.64));
												const gRad = gW / 2;
												const gHalfDiff = (gStep - gW) / 2;
												ctx.fillStyle = token("wave-stage");
												ctx.globalAlpha = 0.22;
												ctx.beginPath();
												for (let i = 0; i < ghostBars.length; i++) {
													const barH = Math.max(
														2,
														Math.min(height - 8, ghostBars[i].peakPt),
													);
													const x = padX + i * gStep + gHalfDiff;
													ctx.roundRect(x, midY - barH / 2, gW, barH, gRad);
												}
												ctx.fill();
											}
										}

										const bars = sampleEnvelope(
											activeTrackWaveform(),
											targetBars,
										);
										if (bars.length === 0) return;

										const n = bars.length;
										const step = usableW / n;
										const barW = Math.max(1.5, Math.min(3.8, step * 0.68));
										const halfDiff = (step - barW) / 2;
										const radius = barW / 2;
										const maxH = height - 8;
										const waveColor = token(activeWaveColorToken());
										const headFrac = studioStore.playerLoaded()
											? playheadPct() / 100
											: -1;
										const splitIdx =
											headFrac < 0
												? 0
												: Math.max(
														0,
														Math.min(n, Math.floor(headFrac * n + 0.5)),
													);

										// Batch fills into <=4 paths instead of 2*N separate beginPath/fill calls.
										ctx.fillStyle = waveColor;

										if (splitIdx > 0) {
											ctx.globalAlpha = 0.45;
											ctx.beginPath();
											for (let i = 0; i < splitIdx; i++) {
												const peakH = Math.max(
													3,
													Math.min(maxH, bars[i].peakPt),
												);
												const x = padX + i * step + halfDiff;
												ctx.roundRect(x, midY - peakH / 2, barW, peakH, radius);
											}
											ctx.fill();

											ctx.globalAlpha = 0.94;
											ctx.beginPath();
											for (let i = 0; i < splitIdx; i++) {
												const peakH = Math.max(
													3,
													Math.min(maxH, bars[i].peakPt),
												);
												const rmsH = Math.max(
													2,
													Math.min(peakH, bars[i].rmsPt),
												);
												const x = padX + i * step + halfDiff;
												ctx.roundRect(x, midY - rmsH / 2, barW, rmsH, radius);
											}
											ctx.fill();
										}

										if (splitIdx < n) {
											ctx.globalAlpha = 0.28;
											ctx.beginPath();
											for (let i = splitIdx; i < n; i++) {
												const peakH = Math.max(
													3,
													Math.min(maxH, bars[i].peakPt),
												);
												const x = padX + i * step + halfDiff;
												ctx.roundRect(x, midY - peakH / 2, barW, peakH, radius);
											}
											ctx.fill();

											ctx.globalAlpha = 0.62;
											ctx.beginPath();
											for (let i = splitIdx; i < n; i++) {
												const peakH = Math.max(
													3,
													Math.min(maxH, bars[i].peakPt),
												);
												const rmsH = Math.max(
													2,
													Math.min(peakH, bars[i].rmsPt),
												);
												const x = padX + i * step + halfDiff;
												ctx.roundRect(x, midY - rmsH / 2, barW, rmsH, radius);
											}
											ctx.fill();
										}
										ctx.globalAlpha = 1;
									}}
								/>

								{/* Active loop range highlight */}
								<If when={loopBoundsPct()}>
									{(bounds) => (
										<View
											class="pointer-events-none absolute inset-y-0 border-x border-primary bg-primary/12"
											style={{
												left: `${bounds().leftPct}%`,
												width: `${bounds().widthPct}%`,
											}}
										/>
									)}
								</If>

								{/* Keyboard-accessible proportional clip blocks with in-block song title */}
								<If when={totalDuration() > 0}>
									<View class="absolute inset-0">
										<Each of={indexedClips()} key={(entry) => entry.index}>
											{(entry) => {
												const dur = () => Math.max(0.001, totalDuration());
												const leftPct = () =>
													Math.max(
														0,
														Math.min(
															100,
															(entry().clip.stageStart / dur()) * 100,
														),
													);
												const widthPct = () =>
													Math.max(
														1,
														Math.min(
															100 - leftPct(),
															((entry().clip.stageEnd -
																entry().clip.stageStart) /
																dur()) *
																100,
														),
													);
												const selected = () =>
													studioStore.selectedClipIndex() === entry().index;
												const showLabel = () =>
													entry().clip.kind !== "unmatched" &&
													entry().clip.source &&
													widthPct() * zoom() >= 9;
												return (
													<View
														class="absolute inset-y-1"
														style={{
															left: `${leftPct()}%`,
															width: `${widthPct()}%`,
														}}
													>
														<Button
															variant="ghost"
															size="xs"
															accessibilityLabel={clipAccessibleName(
																entry().clip,
																entry().index,
															)}
															class={clipOverlayClass(entry().clip, selected())}
															onPress={() =>
																studioStore.selectClip(entry().index)
															}
														>
															<If when={showLabel()}>
																<Text class="min-w-0 flex-1 truncate text-xs font-medium text-foreground">
																	{basename(entry().clip.source ?? "")}
																</Text>
															</If>
														</Button>
													</View>
												);
											}}
										</Each>
									</View>
								</If>

								{/* Hover scrubber line */}
								<If when={hoverPct() !== null}>
									<View
										class="pointer-events-none absolute inset-y-0 w-px bg-foreground/45"
										style={{ left: `${hoverPct() ?? 0}%` }}
									/>
								</If>

								{/* Live playhead with DAW cap */}
								<If when={studioStore.playerLoaded() && totalDuration() > 0}>
									<View
										testID="studio-waveform-playhead"
										class="pointer-events-none absolute inset-y-0 items-center"
										style={{ left: `${playheadPct()}%` }}
									>
										<View class="h-1.5 w-2 rounded-b-(--radius-inset) bg-primary" />
										<View class="w-0.5 flex-1 bg-primary" />
									</View>
								</If>
							</View>
						</View>
					</Scroll>
				</View>
			</View>
		</If>
	);
}
