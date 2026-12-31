import { Text, View } from "nsh";
import type { AudioStats } from "../../../shared/audio/types";
import {
	formatBytes,
	formatClock,
	formatDb,
	formatSampleRate,
} from "../../../shared/format";
import { t } from "../../../shared/i18n";
import { Badge, cx, MOTION_CLASS, Reveal, Separator } from "../../../ui";
import { studioStore } from "../state/studioStore";
import { formatChannels } from "../utils/formatters";

interface MetricItemProps {
	label: string;
	value: string;
	warning?: string | null;
}

function MetricItem(props: MetricItemProps) {
	return (
		<View class="gap-0.5">
			<Text class="text-xs text-muted-foreground">{props.label}</Text>
			<View class="flex-row items-center gap-1.5">
				<Text class="text-xs font-medium tabular-nums text-foreground">
					{props.value}
				</Text>
				<If when={props.warning}>
					{(warn) => <Badge label={warn()} variant="warning" />}
				</If>
			</View>
		</View>
	);
}

function isNearClipping(stats: AudioStats): boolean {
	return (
		typeof stats.peakDbfs === "number" &&
		Number.isFinite(stats.peakDbfs) &&
		stats.peakDbfs > -0.3
	);
}

/**
 * Computes Cancellation Δ dB (Stage RMS − Live Vocal RMS).
 * Prefers exact `stageRmsDbfs` reported by the Rust DSP engine; falls back to
 * reconstructed stereo output power or waveform peak approximation when absent.
 */
function computeReductionDb(
	vocalStats: AudioStats | null,
	backingStats: AudioStats | null,
): number | null {
	if (
		!vocalStats ||
		typeof vocalStats.rmsDbfs !== "number" ||
		!Number.isFinite(vocalStats.rmsDbfs)
	) {
		return null;
	}
	const exactStageRms = studioStore.lastResult()?.stageRmsDbfs;
	if (typeof exactStageRms === "number" && Number.isFinite(exactStageRms)) {
		return exactStageRms - vocalStats.rmsDbfs;
	}
	if (
		backingStats &&
		typeof backingStats.rmsDbfs === "number" &&
		Number.isFinite(backingStats.rmsDbfs)
	) {
		const vocalPower = 10 ** (vocalStats.rmsDbfs / 10);
		const backingPower = 10 ** (backingStats.rmsDbfs / 10);
		const stageRmsDb =
			10 * Math.log10(Math.max(1e-12, vocalPower + backingPower));
		return stageRmsDb - vocalStats.rmsDbfs;
	}
	const wave = studioStore.stageWaveform();
	if (wave && wave.maxs.length > 0) {
		let sumSq = 0;
		for (let i = 0; i < wave.maxs.length; i++) {
			const mag = Math.max(
				Math.abs(wave.mins[i] ?? 0),
				Math.abs(wave.maxs[i] ?? 0),
			);
			// Peak-to-RMS approximation (~0.5 factor across bucketed peaks)
			const est = mag * 0.5;
			sumSq += est * est;
		}
		const rms = Math.sqrt(sumSq / wave.maxs.length);
		if (rms > 1e-6) {
			const stageRmsDb = 20 * Math.log10(rms);
			return stageRmsDb - vocalStats.rmsDbfs;
		}
	}
	return null;
}

/** Compact horizontal output telemetry strip (hidden until an isolation result exists). */
export function TelemetryStrip() {
	const primaryStats = (): AudioStats | null =>
		studioStore.lastResult()?.audioStats[0] ?? null;

	const backingStats = (): AudioStats | null =>
		studioStore.lastResult()?.audioStats[1] ?? null;

	const isBackingOnly = (): boolean => studioStore.tracks() === "backing";

	const matchedClipCount = (): number => {
		const clips = studioStore.lastResult()?.analysis.clips ?? [];
		return clips.filter((c) => c.kind !== "unmatched").length;
	};

	const reductionDb = (): number | null => {
		if (isBackingOnly()) return null;
		return computeReductionDb(primaryStats(), backingStats());
	};

	return (
		<If when={primaryStats()}>
			{(stats) => (
				<Reveal
					testID="studio-telemetry-strip"
					distance={8}
					speed="base"
					class={cx(
						"gap-2 rounded-(--radius-lg) border border-border bg-card px-4 py-2.5",
						MOTION_CLASS.theme,
					)}
				>
					<View class="flex-row flex-wrap items-center gap-4">
						<Badge
							label={isBackingOnly() ? t("track_backing") : t("track_vocal")}
							variant={isBackingOnly() ? "info" : "primary"}
						/>
						<MetricItem
							label={t("audio_duration")}
							value={formatClock(stats().durationSeconds)}
						/>
						<MetricItem
							label={t("audio_sample_rate")}
							value={formatSampleRate(stats().sampleRate)}
						/>
						<MetricItem
							label={t("telemetry_channels")}
							value={formatChannels(stats().channels)}
						/>
						<MetricItem
							label={t("audio_bit_depth")}
							value={`${stats().bitDepth}-bit`}
						/>
						<MetricItem
							label={t("audio_peak")}
							value={formatDb(stats().peakDbfs)}
							warning={
								isNearClipping(stats()) ? t("telemetry_clip_warning") : null
							}
						/>
						<MetricItem
							label={t("audio_rms")}
							value={formatDb(stats().rmsDbfs)}
						/>
						<If when={reductionDb() !== null}>
							<MetricItem
								label={t("telemetry_reduction")}
								value={`${(reductionDb() ?? 0) >= 0 ? "+" : ""}${(reductionDb() ?? 0).toFixed(1)} dB`}
							/>
						</If>
						<MetricItem
							label={t("audio_file_size")}
							value={formatBytes(stats().fileSize)}
						/>
						<Separator orientation="vertical" class="h-6" />
						<MetricItem
							label={t("telemetry_clips")}
							value={String(matchedClipCount())}
						/>
						<MetricItem
							label={t("telemetry_elapsed")}
							value={formatClock(
								(studioStore.lastResult()?.elapsedMs ?? 0) / 1000,
								true,
							)}
						/>
					</View>

					<If when={backingStats()}>
						{(backing) => (
							<View class="flex-row flex-wrap items-center gap-4">
								<Badge label={t("track_backing")} variant="info" />
								<MetricItem
									label={t("audio_peak")}
									value={formatDb(backing().peakDbfs)}
									warning={
										isNearClipping(backing())
											? t("telemetry_clip_warning")
											: null
									}
								/>
								<MetricItem
									label={t("audio_rms")}
									value={formatDb(backing().rmsDbfs)}
								/>
								<MetricItem
									label={t("audio_file_size")}
									value={formatBytes(backing().fileSize)}
								/>
							</View>
						)}
					</If>
				</Reveal>
			)}
		</If>
	);
}
