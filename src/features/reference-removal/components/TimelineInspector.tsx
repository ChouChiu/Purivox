import { keymap, List, signal, Text, View, windowSize } from "nsh";
import type { TimelineClip } from "../../../shared/audio/types";
import { basename, formatRange, parseRange } from "../../../shared/format";
import { t } from "../../../shared/i18n";
import {
	animateLayoutChange,
	Button,
	Card,
	CardContent,
	CardHeader,
	cx,
	EmptyState,
	Icon,
	IconButton,
	Reveal,
	SearchInput,
	type SelectOption,
	Separator,
	Tooltip,
} from "../../../ui";
import { studioStore } from "../state/studioStore";
import { ManualClipForm } from "./ManualClipForm";
import { TimelineClipRow } from "./TimelineClipRow";
import { WaveformCanvas } from "./WaveformCanvas";

const WIDE_TABLE_BREAKPOINT = 1024;

interface IndexedClip {
	index: number;
	clip: TimelineClip;
}

export interface TimelineInspectorProps {
	/** Whether the Studio workspace is currently active/visible. */
	active?: boolean;
}

/**
 * DAW-grade timeline inspector: dynamic Peak+RMS WaveformCanvas, Undo/Redo history,
 * batch enable/disable, search filter, missing-sources banner, responsive wide table
 * or narrow stacked card list, and manual clip creation form.
 */
export function TimelineInspector(props: TimelineInspectorProps) {
	const showManualForm = signal(false);
	const manualStageRange = signal("00:00.000 - 00:30.000");
	const manualSourceRange = signal("00:00.000 - 00:30.000");
	const manualSource = signal<string | null>(null);
	const manualError = signal<string | null>(null);
	const clipFilter = signal("");

	const isWideTable = () => windowSize().width >= WIDE_TABLE_BREAKPOINT;
	const isActive = () => props.active ?? true;

	// Timeline Undo / Redo keyboard shortcuts when Studio is visible and not typing in an input.
	keymap.bind(
		{
			"mod+z": () => {
				if (isActive() && !studioStore.busy() && studioStore.canUndo()) {
					studioStore.undoTimeline();
				}
			},
			"mod+shift+z": () => {
				if (isActive() && !studioStore.busy() && studioStore.canRedo()) {
					studioStore.redoTimeline();
				}
			},
		},
		{ when: "notEditing" },
	);

	const totalDuration = (): number => {
		const fromAnalysis = studioStore.analysis()?.durationSeconds ?? 0;
		if (fromAnalysis > 0) return fromAnalysis;
		const fromWave = studioStore.stageWaveform()?.durationSeconds ?? 0;
		if (fromWave > 0) return fromWave;
		return studioStore.stageProbe()?.durationSeconds ?? 0;
	};

	const indexedClips = (): IndexedClip[] =>
		studioStore.clips().map((clip, index) => ({ index, clip }));

	const filteredClips = (): IndexedClip[] => {
		const all = indexedClips();
		if (all.length <= 6) return all;
		const q = clipFilter().trim().toLowerCase();
		if (!q) return all;
		return all.filter(({ clip }) => {
			const srcName = clip.source ? basename(clip.source).toLowerCase() : "";
			const range = formatRange(clip.stageStart, clip.stageEnd).toLowerCase();
			return (
				srcName.includes(q) ||
				clip.kind.toLowerCase().includes(q) ||
				range.includes(q)
			);
		});
	};

	const matchedClipCount = (): number =>
		studioStore.clips().filter((clip) => clip.kind !== "unmatched").length;

	/** Only flag sources that have neither a full-song match nor any fragment/manual clip. */
	const trulyMissingSources = (): string[] => {
		const matched = new Set<string>();
		for (const clip of studioStore.clips()) {
			if (clip.kind !== "unmatched" && clip.source) {
				matched.add(clip.source);
			}
		}
		return studioStore.missingSources().filter((src) => !matched.has(src));
	};

	const summaryText = (): string => {
		const current = studioStore.analysis();
		if (!current) return "";
		const songs = current.clips.filter((c) => c.kind === "song").length;
		const fragments = current.clips.filter((c) => c.kind === "fragment").length;
		const missing = current.missingSources.length;
		return t("stage_analysis_summary", { songs, fragments, missing });
	};

	const sourceOptions = (): SelectOption[] =>
		studioStore.sourcePaths().map((p) => ({
			value: p,
			title: basename(p),
		}));

	const openManualForm = (
		preselectedSource?: string,
		gapStart?: number,
		gapEnd?: number,
	) => {
		const defaultSrc =
			preselectedSource ??
			studioStore.selectedSourcePath() ??
			studioStore.sourcePaths()[0] ??
			null;
		manualSource.set(defaultSrc);

		if (
			typeof gapStart === "number" &&
			typeof gapEnd === "number" &&
			gapEnd > gapStart
		) {
			const span = Math.max(1, gapEnd - gapStart);
			manualStageRange.set(formatRange(gapStart, gapEnd));
			manualSourceRange.set(formatRange(0, span));
		} else {
			const gap = studioStore
				.clips()
				.find((c) => c.kind === "unmatched" && c.stageEnd - c.stageStart >= 1);
			if (gap) {
				const span = Math.max(1, gap.stageEnd - gap.stageStart);
				manualStageRange.set(formatRange(gap.stageStart, gap.stageEnd));
				manualSourceRange.set(formatRange(0, span));
			} else {
				const end = Math.min(30, Math.max(5, totalDuration() || 30));
				manualStageRange.set(formatRange(0, end));
				manualSourceRange.set(formatRange(0, end));
			}
		}

		manualError.set(null);
		animateLayoutChange("fast");
		showManualForm.set(true);
	};

	const submitManualClip = () => {
		const stageRange = parseRange(manualStageRange());
		const sourceRange = parseRange(manualSourceRange());
		if (!stageRange || !sourceRange) {
			manualError.set(t("stage_invalid_edit"));
			return;
		}
		const chosen =
			manualSource() ??
			studioStore.selectedSourcePath() ??
			studioStore.sourcePaths()[0];
		if (!chosen) {
			manualError.set(t("warn_no_source"));
			return;
		}
		const ok = studioStore.addManualClip({
			stageStart: stageRange[0],
			stageEnd: stageRange[1],
			source: chosen,
			sourceStart: sourceRange[0],
			sourceEnd: sourceRange[1],
		});
		if (ok) {
			animateLayoutChange("fast");
			showManualForm.set(false);
			manualError.set(null);
		}
	};

	const listHeightClass = (): string => {
		if (isWideTable()) {
			return "min-h-0 flex-1";
		}
		const count = filteredClips().length;
		if (count <= 1) return "h-36";
		if (count <= 2) return "h-72";
		return "h-96";
	};

	return (
		<Card testID="studio-timeline-card" class="min-h-0 flex-1">
			<CardHeader
				title={t("stage_timeline")}
				description={t("stage_timeline_hint")}
				trailing={
					<View class="flex-row flex-wrap items-center gap-1.5">
						<If when={matchedClipCount() > 0}>
							<Button
								variant="ghost"
								size="xs"
								label={t("timeline_enable_all")}
								disabled={studioStore.busy()}
								onPress={() => studioStore.setAllClipsEnabled(true)}
							/>
							<Button
								variant="ghost"
								size="xs"
								label={t("timeline_disable_all")}
								disabled={studioStore.busy()}
								onPress={() => studioStore.setAllClipsEnabled(false)}
							/>
						</If>
						<IconButton
							icon="undo"
							size="sm"
							variant="ghost"
							disabled={studioStore.busy() || !studioStore.canUndo()}
							accessibilityLabel={t("timeline_undo")}
							tooltip={
								<Tooltip
									label={t("timeline_undo")}
									shortcut={keymap.label("mod+z")}
								/>
							}
							testID="studio-timeline-undo-btn"
							onPress={() => studioStore.undoTimeline()}
						/>
						<IconButton
							icon="redo"
							size="sm"
							variant="ghost"
							disabled={studioStore.busy() || !studioStore.canRedo()}
							accessibilityLabel={t("timeline_redo")}
							tooltip={
								<Tooltip
									label={t("timeline_redo")}
									shortcut={keymap.label("mod+shift+z")}
								/>
							}
							testID="studio-timeline-redo-btn"
							onPress={() => studioStore.redoTimeline()}
						/>
						<If when={studioStore.sourcePaths().length > 0}>
							<Button
								variant="secondary"
								size="sm"
								icon="plus"
								label={t("stage_add_clip")}
								disabled={studioStore.busy()}
								testID="studio-add-clip-btn"
								onPress={() => openManualForm()}
							/>
						</If>
					</View>
				}
			/>

			<CardContent class="min-h-0 flex-1 gap-3">
				<WaveformCanvas />

				{/* Actionable inline banner for unmatched missingSources */}
				<If when={trulyMissingSources().length > 0}>
					<Reveal
						testID="studio-missing-sources-banner"
						distance={6}
						speed="fast"
						class="gap-2 rounded-(--radius) border border-warning/40 bg-warning/10 p-3"
					>
						<View class="flex-row items-center gap-2">
							<Icon name="alert-triangle" size={14} color="warning" />
							<Text class="text-xs font-medium text-foreground">
								{t("timeline_missing_sources")}
							</Text>
						</View>
						<View class="gap-1.5">
							<Each of={trulyMissingSources()} key={(src) => src}>
								{(src) => (
									<View class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius-inset) bg-card/80 px-2.5 py-1.5">
										<Text
											class="min-w-0 flex-1 truncate text-xs text-foreground"
											tooltip={<Tooltip label={src()} />}
										>
											{basename(src())}
										</Text>
										<Button
											variant="secondary"
											size="xs"
											icon="plus"
											label={t("timeline_add_missing")}
											disabled={studioStore.busy()}
											onPress={() => {
												const added = studioStore.addManualClip({
													source: src(),
												});
												if (!added) {
													openManualForm(src());
												}
											}}
										/>
									</View>
								)}
							</Each>
						</View>
					</Reveal>
				</If>

				{/* Manual clip inline creation form */}
				<If when={showManualForm()}>
					<ManualClipForm
						source={manualSource()}
						stageRange={manualStageRange()}
						sourceRange={manualSourceRange()}
						error={manualError()}
						sourceOptions={sourceOptions()}
						totalDuration={totalDuration()}
						onSourceChange={(val) => manualSource.set(val)}
						onStageRangeChange={(val) => manualStageRange.set(val)}
						onSourceRangeChange={(val) => manualSourceRange.set(val)}
						onCancel={() => {
							animateLayoutChange("fast");
							showManualForm.set(false);
						}}
						onSubmit={submitManualClip}
					/>
				</If>

				{/* Clip list or studio empty state */}
				<If
					when={studioStore.clips().length > 0}
					else={
						<View class="min-h-48 flex-1 items-center justify-center rounded-(--radius) border border-dashed border-border/80 bg-muted/20 px-6 py-8">
							<EmptyState
								icon="audio-waveform"
								title={t("timeline_empty_title")}
								description={t("timeline_empty_desc")}
								action={
									<If
										when={!studioStore.stagePath().trim()}
										else={
											<If
												when={studioStore.sourcePaths().length === 0}
												else={
													<Button
														variant="primary"
														size="sm"
														icon="search"
														label={t("stage_analyze")}
														disabled={!studioStore.canAnalyze()}
														testID="timeline-empty-analyze-btn"
														onPress={() => {
															void studioStore.runAnalyze();
														}}
													/>
												}
											>
												<Button
													variant="primary"
													size="sm"
													icon="plus"
													label={t("sources_add_files")}
													disabled={studioStore.busy()}
													testID="timeline-empty-add-sources-btn"
													onPress={() => {
														void studioStore.pickSourceFiles();
													}}
												/>
											</If>
										}
									>
										<Button
											variant="primary"
											size="sm"
											icon="folder-open"
											label={t("home_open_stage")}
											disabled={studioStore.busy()}
											testID="timeline-empty-pick-stage-btn"
											onPress={() => {
												void studioStore.pickStageFile();
											}}
										/>
									</If>
								}
							/>
						</View>
					}
				>
					<Reveal distance={8} speed="base" class="min-h-0 flex-1 gap-1.5">
						<If when={studioStore.clips().length > 6}>
							<SearchInput
								size="xs"
								value={clipFilter()}
								placeholder={t("timeline_filter_placeholder")}
								accessibilityLabel={t("timeline_filter_placeholder")}
								onChange={(val) => clipFilter.set(val)}
							/>
						</If>

						<If when={isWideTable()}>
							{/* Wide column headers */}
							<View class="flex-row items-center gap-2 py-1 pr-4 pl-2">
								<Text class="w-10 text-xs font-medium text-muted-foreground">
									{t("stage_clip_enabled")}
								</Text>
								<Text class="w-20 text-xs font-medium text-muted-foreground">
									{t("stage_clip_type")}
								</Text>
								<Text class="w-40 text-xs font-medium text-muted-foreground">
									{t("stage_clip_time")}
								</Text>
								<Text class="w-40 text-xs font-medium text-muted-foreground">
									{t("stage_source_time")}
								</Text>
								<Text class="w-14 text-right text-xs font-medium text-muted-foreground">
									{t("stage_clip_speed")}
								</Text>
								<Text class="w-14 text-right text-xs font-medium text-muted-foreground">
									{t("stage_confidence")}
								</Text>
								<Text class="min-w-0 flex-1 text-xs font-medium text-muted-foreground">
									{t("stage_clip_source")}
								</Text>
							</View>
							<Separator />
						</If>

						{/* Virtualized list: wide 7-column rows or narrow stacked cards */}
						<List
							each={filteredClips()}
							keyExtractor={(entry) =>
								`${entry.index}-${entry.clip.stageStart}-${entry.clip.stageEnd}`
							}
							estimatedItemSize={isWideTable() ? 42 : 132}
							class={cx("pr-2", listHeightClass())}
						>
							{(entry) => (
								<TimelineClipRow
									clip={entry().clip}
									index={entry().index}
									wide={isWideTable()}
									hasSources={studioStore.sourcePaths().length > 0}
									onAddInGap={(start, end) =>
										openManualForm(undefined, start, end)
									}
								/>
							)}
						</List>

						{/* Analysis summary footer */}
						<If when={summaryText().length > 0}>
							<View class="pt-2">
								<Text class="text-xs text-muted-foreground">
									{summaryText()}
								</Text>
							</View>
						</If>
					</Reveal>
				</If>
			</CardContent>
		</Card>
	);
}
