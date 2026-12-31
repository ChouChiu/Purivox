import { Text, View } from "nsh";
import { formatRange, parseRange } from "../../../shared/format";
import { t } from "../../../shared/i18n";
import { Button, Input, Reveal, Select, type SelectOption } from "../../../ui";
import { studioStore } from "../state/studioStore";

export interface ManualClipFormProps {
	source: string | null;
	stageRange: string;
	sourceRange: string;
	error: string | null;
	sourceOptions: SelectOption[];
	totalDuration: number;
	onSourceChange: (value: string | null) => void;
	onStageRangeChange: (value: string) => void;
	onSourceRangeChange: (value: string) => void;
	onCancel: () => void;
	onSubmit: () => void;
}

/** Inline form for manually mapping a song source onto a stage time range. */
export function ManualClipForm(props: ManualClipFormProps) {
	const applyPlayheadStart = () => {
		const parsed = parseRange(props.stageRange);
		const currentSpan = parsed ? Math.max(1, parsed[1] - parsed[0]) : 30;
		const start = Math.max(0, studioStore.positionSeconds());
		const maxDur =
			props.totalDuration > 0 ? props.totalDuration : start + currentSpan;
		const end = Math.min(maxDur, Math.max(start + 1, start + currentSpan));
		props.onStageRangeChange(formatRange(start, end));
	};

	return (
		<Reveal
			testID="studio-manual-clip-form"
			distance={6}
			speed="fast"
			class="gap-2.5 rounded-(--radius) border border-border bg-muted/30 p-3"
		>
			<View class="flex-row flex-wrap items-end gap-2">
				<View class="min-w-40 flex-1 gap-1">
					<Text class="text-xs font-medium text-foreground">
						{t("stage_clip_source")}
					</Text>
					<Select
						items={props.sourceOptions}
						value={props.source}
						size="sm"
						accessibilityLabel={t("stage_clip_source")}
						onChange={(val) => props.onSourceChange(val)}
					/>
				</View>
				<View class="w-44 gap-1">
					<View class="flex-row items-center justify-between gap-1">
						<Text class="text-xs font-medium text-foreground">
							{t("stage_clip_time")}
						</Text>
						<If when={studioStore.playerLoaded()}>
							<Button
								variant="ghost"
								size="xs"
								label={t("timeline_set_from_playhead")}
								onPress={applyPlayheadStart}
							/>
						</If>
					</View>
					<Input
						size="sm"
						mono
						value={props.stageRange}
						accessibilityLabel={t("stage_clip_time")}
						onChange={(val) => props.onStageRangeChange(val)}
					/>
				</View>
				<View class="w-44 gap-1">
					<Text class="text-xs font-medium text-foreground">
						{t("stage_source_time")}
					</Text>
					<Input
						size="sm"
						mono
						value={props.sourceRange}
						accessibilityLabel={t("stage_source_time")}
						onChange={(val) => props.onSourceRangeChange(val)}
					/>
				</View>
			</View>
			<If when={props.error}>
				{(err) => <Text class="text-xs text-destructive">{err()}</Text>}
			</If>
			<View class="flex-row items-center justify-end gap-2">
				<Button
					variant="ghost"
					size="xs"
					label={t("cancel")}
					onPress={props.onCancel}
				/>
				<Button
					variant="primary"
					size="xs"
					icon="plus"
					label={t("stage_add_clip")}
					onPress={props.onSubmit}
				/>
			</View>
		</Reveal>
	);
}
