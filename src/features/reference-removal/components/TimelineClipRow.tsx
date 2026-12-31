import { signal, Text, View } from "nsh";
import type { TimelineClip } from "../../../shared/audio/types";
import {
	basename,
	formatClock,
	formatRange,
	formatSpeed,
	parseRange,
} from "../../../shared/format";
import { t } from "../../../shared/i18n";
import {
	Badge,
	type BadgeVariant,
	Button,
	Checkbox,
	ContextMenu,
	cx,
	FOCUS_RING,
	IconButton,
	Input,
	MenuItem,
	MenuSeparator,
	MOTION_CLASS,
	Tooltip,
} from "../../../ui";
import { studioStore } from "../state/studioStore";

function clipBadgeMeta(clip: TimelineClip): {
	label: string;
	variant: BadgeVariant;
} {
	if (clip.manual) {
		return { label: t("stage_manual_label"), variant: "warning" };
	}
	if (clip.kind === "song") {
		return { label: t("stage_type_song"), variant: "primary" };
	}
	if (clip.kind === "fragment") {
		return { label: t("stage_type_fragment"), variant: "info" };
	}
	return { label: t("stage_type_unmatched"), variant: "neutral" };
}

interface RangeCellProps {
	start: number;
	end: number;
	disabled: boolean;
	accessibilityLabel: string;
	onCommit: (start: number, end: number) => boolean;
}

function RangeCell(props: RangeCellProps) {
	// Key drafts by the current clip bounds so NSH <List> row recycling never leaks edits.
	const rangeKey = () => `${props.start.toFixed(3)}:${props.end.toFixed(3)}`;
	const draft = signal<{ key: string; value: string } | null>(null);
	const invalidKey = signal<string | null>(null);

	const displayed = () => {
		const currentDraft = draft();
		if (currentDraft && currentDraft.key === rangeKey()) {
			return currentDraft.value;
		}
		return formatRange(props.start, props.end);
	};

	const commit = (raw: string) => {
		const key = rangeKey();
		const parsed = parseRange(raw);
		if (!parsed) {
			invalidKey.set(key);
			return;
		}
		const ok = props.onCommit(parsed[0], parsed[1]);
		if (ok) {
			invalidKey.set(null);
			draft.set(null);
		} else {
			invalidKey.set(key);
		}
	};

	return (
		<Input
			size="xs"
			mono
			value={displayed()}
			disabled={props.disabled}
			invalid={invalidKey() === rangeKey()}
			accessibilityLabel={props.accessibilityLabel}
			onChange={(val) => {
				const key = rangeKey();
				draft.set({ key, value: val });
				if (invalidKey() === key) invalidKey.set(null);
			}}
			onSubmit={(text) => commit(text)}
			onBlur={() => {
				const current = draft();
				if (current && current.key === rangeKey()) {
					commit(current.value);
				}
			}}
		/>
	);
}

export interface TimelineClipRowProps {
	clip: TimelineClip;
	index: number;
	wide: boolean;
	hasSources: boolean;
	onAddInGap: (stageStart: number, stageEnd: number) => void;
}

/** Single timeline segment rendered as a wide table row or narrow card with a DAW context menu. */
export function TimelineClipRow(props: TimelineClipRowProps) {
	const clip = () => props.clip;
	const idx = () => props.index;
	const selected = () => studioStore.selectedClipIndex() === idx();
	const badge = () => clipBadgeMeta(clip());

	const confidenceLabel = () => {
		if (clip().kind === "unmatched") return "—";
		if (clip().manual) return t("stage_manual_label");
		return `${Math.round(clip().confidence * 100)}%`;
	};

	const sourceLabel = () =>
		clip().source ? basename(clip().source ?? "") : t("stage_unmatched_label");

	const rowSelectLabel = () =>
		`${idx() + 1}. ${sourceLabel()} (${formatClock(clip().stageStart)} - ${formatClock(clip().stageEnd)})`;

	const previewAndLoopClip = () => {
		const c = clip();
		studioStore.selectClip(idx());
		if (c.stageEnd > c.stageStart) {
			studioStore.setLoopEnabled(true, [c.stageStart, c.stageEnd]);
		}
		if (studioStore.playerLoaded()) {
			studioStore.seekPreview(c.stageStart);
			studioStore.playPreview();
		}
	};

	const rowContent = (
		<If
			when={props.wide}
			else={
				/* Narrow (< 1024pt) responsive stacked segment card */
				<View
					class={cx(
						"mb-2 gap-2 rounded-(--radius) border p-2.5",
						MOTION_CLASS.row,
						selected()
							? "border-primary bg-accent/60"
							: "border-border bg-card",
						!clip().enabled && clip().kind !== "unmatched" ? "opacity-60" : "",
					)}
				>
					<View class="flex-row items-center justify-between gap-2">
						<View class="min-w-0 flex-1 flex-row items-center gap-2">
							<Checkbox
								checked={clip().enabled}
								disabled={clip().kind === "unmatched" || studioStore.busy()}
								accessibilityLabel={t("stage_clip_enabled")}
								onChange={() => studioStore.toggleClip(idx())}
							/>
							<Button
								variant="ghost"
								size="xs"
								accessibilityLabel={rowSelectLabel()}
								class={cx("min-w-0 flex-1 justify-start px-1.5", FOCUS_RING)}
								onPress={() => studioStore.selectClip(idx())}
							>
								<Badge label={badge().label} variant={badge().variant} />
								<Text class="min-w-0 flex-1 truncate text-xs font-medium text-foreground">
									{sourceLabel()}
								</Text>
							</Button>
						</View>

						<View class="shrink-0 flex-row items-center gap-1">
							<If when={clip().kind === "unmatched" && props.hasSources}>
								<Button
									variant="secondary"
									size="xs"
									icon="plus"
									label={t("timeline_add_in_gap")}
									disabled={studioStore.busy()}
									onPress={() =>
										props.onAddInGap(clip().stageStart, clip().stageEnd)
									}
								/>
							</If>
							<If
								when={clip().kind !== "unmatched" && studioStore.playerLoaded()}
							>
								<IconButton
									icon="play"
									size="xs"
									variant="ghost"
									accessibilityLabel={t("timeline_preview_clip")}
									tooltip={<Tooltip label={t("timeline_preview_clip")} />}
									onPress={previewAndLoopClip}
								/>
							</If>
							<If when={clip().manual}>
								<IconButton
									icon="trash"
									size="xs"
									variant="ghost"
									disabled={studioStore.busy()}
									accessibilityLabel={t("stage_remove_clip")}
									onPress={() => studioStore.removeClip(idx())}
								/>
							</If>
						</View>
					</View>

					<View class="gap-1.5">
						<View class="gap-0.5">
							<Text class="text-xs text-muted-foreground">
								{t("stage_clip_time")}
							</Text>
							<If
								when={clip().kind !== "unmatched"}
								else={
									<Text class="px-2 text-xs tabular-nums text-muted-foreground">
										{formatRange(clip().stageStart, clip().stageEnd)}
									</Text>
								}
							>
								<RangeCell
									start={clip().stageStart}
									end={clip().stageEnd}
									disabled={studioStore.busy()}
									accessibilityLabel={t("stage_clip_time")}
									onCommit={(start, end) =>
										studioStore.editClip(idx(), {
											stageStart: start,
											stageEnd: end,
										})
									}
								/>
							</If>
						</View>

						<If when={clip().kind !== "unmatched"}>
							<View class="gap-0.5">
								<Text class="text-xs text-muted-foreground">
									{t("stage_source_time")}
								</Text>
								<RangeCell
									start={clip().sourceStart}
									end={clip().sourceEnd}
									disabled={studioStore.busy()}
									accessibilityLabel={t("stage_source_time")}
									onCommit={(start, end) =>
										studioStore.editClip(idx(), {
											sourceStart: start,
											sourceEnd: end,
										})
									}
								/>
							</View>
						</If>
					</View>

					<View class="flex-row items-center justify-between gap-2 pt-0.5">
						<Text class="text-xs tabular-nums text-muted-foreground">
							{`${t("stage_clip_speed")}: ${formatSpeed(clip().speed)}`}
						</Text>
						<Text class="text-xs tabular-nums text-muted-foreground">
							{`${t("stage_confidence")}: ${confidenceLabel()}`}
						</Text>
					</View>
				</View>
			}
		>
			{/* Wide (>= 1024pt) aligned 7-column row */}
			<View
				class={cx(
					"flex-row items-center gap-2 rounded-(--radius) px-2 py-1.5",
					MOTION_CLASS.row,
					selected() ? "bg-accent" : "hover:bg-muted/60",
					!clip().enabled && clip().kind !== "unmatched" ? "opacity-60" : "",
				)}
			>
				<View class="w-10 items-start">
					<Checkbox
						checked={clip().enabled}
						disabled={clip().kind === "unmatched" || studioStore.busy()}
						accessibilityLabel={t("stage_clip_enabled")}
						onChange={() => studioStore.toggleClip(idx())}
					/>
				</View>

				<View class="w-20">
					<Button
						variant="ghost"
						size="xs"
						accessibilityLabel={rowSelectLabel()}
						class={cx("h-auto px-0 py-0", FOCUS_RING)}
						onPress={() => studioStore.selectClip(idx())}
					>
						<Badge label={badge().label} variant={badge().variant} />
					</Button>
				</View>

				<View class="w-40">
					<If
						when={clip().kind !== "unmatched"}
						else={
							<Text class="px-2 text-xs tabular-nums text-muted-foreground">
								{formatRange(clip().stageStart, clip().stageEnd)}
							</Text>
						}
					>
						<RangeCell
							start={clip().stageStart}
							end={clip().stageEnd}
							disabled={studioStore.busy()}
							accessibilityLabel={t("stage_clip_time")}
							onCommit={(start, end) =>
								studioStore.editClip(idx(), {
									stageStart: start,
									stageEnd: end,
								})
							}
						/>
					</If>
				</View>

				<View class="w-40">
					<If
						when={clip().kind !== "unmatched"}
						else={<Text class="px-2 text-xs text-muted-foreground">—</Text>}
					>
						<RangeCell
							start={clip().sourceStart}
							end={clip().sourceEnd}
							disabled={studioStore.busy()}
							accessibilityLabel={t("stage_source_time")}
							onCommit={(start, end) =>
								studioStore.editClip(idx(), {
									sourceStart: start,
									sourceEnd: end,
								})
							}
						/>
					</If>
				</View>

				<Text class="w-14 text-right text-xs tabular-nums text-muted-foreground">
					{formatSpeed(clip().speed)}
				</Text>

				<Text class="w-14 text-right text-xs tabular-nums text-muted-foreground">
					{confidenceLabel()}
				</Text>

				<View class="min-w-0 flex-1 flex-row items-center justify-between gap-1">
					<Button
						variant="ghost"
						size="xs"
						accessibilityLabel={rowSelectLabel()}
						class={cx("min-w-0 flex-1 justify-start px-1", FOCUS_RING)}
						onPress={() => studioStore.selectClip(idx())}
					>
						<Text
							class="min-w-0 flex-1 truncate text-xs text-foreground"
							tooltip={
								clip().source ? (
									<Tooltip label={clip().source ?? ""} />
								) : undefined
							}
						>
							{sourceLabel()}
						</Text>
					</Button>
					<View class="shrink-0 flex-row items-center gap-0.5">
						<If when={clip().kind === "unmatched" && props.hasSources}>
							<Button
								variant="secondary"
								size="xs"
								icon="plus"
								label={t("timeline_add_in_gap")}
								disabled={studioStore.busy()}
								onPress={() =>
									props.onAddInGap(clip().stageStart, clip().stageEnd)
								}
							/>
						</If>
						<If
							when={clip().kind !== "unmatched" && studioStore.playerLoaded()}
						>
							<IconButton
								icon="play"
								size="xs"
								variant="ghost"
								accessibilityLabel={t("timeline_preview_clip")}
								tooltip={<Tooltip label={t("timeline_preview_clip")} />}
								onPress={previewAndLoopClip}
							/>
						</If>
						<If when={clip().manual}>
							<IconButton
								icon="trash"
								size="xs"
								variant="ghost"
								disabled={studioStore.busy()}
								accessibilityLabel={t("stage_remove_clip")}
								tooltip={<Tooltip label={t("stage_remove_clip")} />}
								onPress={() => studioStore.removeClip(idx())}
							/>
						</If>
					</View>
				</View>
			</View>
		</If>
	);

	return (
		<ContextMenu trigger={rowContent}>
			<MenuItem
				label={t("timeline_preview_clip")}
				icon="play"
				disabled={clip().stageEnd <= clip().stageStart}
				onSelect={previewAndLoopClip}
			/>
			<If when={clip().kind !== "unmatched"}>
				<MenuItem
					label={t("stage_clip_enabled")}
					icon="check-circle"
					checked={clip().enabled}
					disabled={studioStore.busy()}
					onSelect={() => studioStore.toggleClip(idx())}
				/>
				<MenuItem
					label={t("timeline_solo_clip")}
					icon="headphones"
					disabled={studioStore.busy()}
					onSelect={() => studioStore.soloClip(idx())}
				/>
			</If>
			<If when={clip().kind === "unmatched" && props.hasSources}>
				<MenuItem
					label={t("timeline_add_in_gap")}
					icon="plus"
					disabled={studioStore.busy()}
					onSelect={() => props.onAddInGap(clip().stageStart, clip().stageEnd)}
				/>
			</If>
			<MenuItem
				label={t("timeline_copy_range")}
				icon="copy"
				onSelect={() => {
					void studioStore.copyClipRange(idx());
				}}
			/>
			<If when={clip().manual}>
				<MenuSeparator />
				<MenuItem
					label={t("stage_remove_clip")}
					icon="trash"
					destructive
					disabled={studioStore.busy()}
					onSelect={() => studioStore.removeClip(idx())}
				/>
			</If>
		</ContextMenu>
	);
}
