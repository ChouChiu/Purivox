import { platform, signal, Text, View } from "nsh";
import { type OutputTracks, STRENGTH_RANGE } from "../../../shared/audio/types";
import { t, translateKey } from "../../../shared/i18n";
import {
	animateLayoutChange,
	Button,
	Card,
	CardContent,
	CardHeader,
	cx,
	Field,
	Icon,
	IconButton,
	MOTION_CLASS,
	Reveal,
	SegmentedControl,
	Separator,
	Slider,
	Switch,
	type TabOption,
	Tooltip,
} from "../../../ui";
import { studioStore } from "../state/studioStore";

/** Left-rail processing options: tracks, strength, collapsible Advanced DSP, and output path. */
export function ParamsPanel() {
	const advancedOpen = signal(false);

	const trackOptions = (): readonly TabOption<OutputTracks>[] => [
		{ value: "vocal", label: t("output_tracks_vocal") },
		{ value: "backing", label: t("output_tracks_backing") },
		{ value: "both", label: t("output_tracks_both") },
	];

	const outputError = (): string | null => {
		const key = studioStore.validationErrorKey();
		if (
			key === "warn_output_conflict" ||
			key === "warn_no_out" ||
			key === "warn_same_inputs"
		) {
			return translateKey(key);
		}
		return null;
	};

	const toggleAdvanced = () => {
		animateLayoutChange("fast");
		advancedOpen.set(!advancedOpen());
	};

	return (
		<Card testID="studio-params-card" class="flex-1">
			<CardHeader title={t("params")} />
			<CardContent class="gap-3">
				{/* Output tracks */}
				<View class="gap-1.5">
					<Text class="text-xs font-medium text-foreground">
						{t("output_tracks")}
					</Text>
					<SegmentedControl
						items={trackOptions()}
						value={studioStore.tracks()}
						size="sm"
						fullWidth
						disabled={studioStore.busy()}
						accessibilityLabel={t("output_tracks")}
						testID="studio-tracks-segment"
						onChange={(next) => studioStore.setTracks(next)}
					/>
				</View>

				{/* Strength slider */}
				<View class="gap-1">
					<View class="flex-row items-center justify-between gap-2">
						<Text class="text-xs font-medium text-foreground">
							{t("strength")}
						</Text>
						<Text class="text-xs tabular-nums text-muted-foreground">
							{`${studioStore.strength()}%`}
						</Text>
					</View>
					<Slider
						value={studioStore.strength()}
						min={STRENGTH_RANGE.min}
						max={STRENGTH_RANGE.max}
						step={1}
						disabled={studioStore.busy()}
						accessibilityLabel={t("strength")}
						testID="studio-strength-slider"
						onChange={(val) => studioStore.setStrength(val)}
					/>
				</View>

				<Separator />

				{/* Collapsible Advanced DSP disclosure */}
				<View class="gap-3">
					<Button
						variant="ghost"
						size="sm"
						testID="studio-advanced-dsp-toggle"
						accessibilityLabel={t("advanced_dsp")}
						class="w-full justify-between px-1"
						onPress={toggleAdvanced}
					>
						<View class="flex-row items-center gap-1.5">
							<Icon name="sliders" size={14} color="muted-foreground" />
							<Text class="text-xs font-medium text-foreground">
								{t("advanced_dsp")}
							</Text>
						</View>
						<View
							class={cx(
								MOTION_CLASS.transform,
								advancedOpen() ? "rotate-90" : "rotate-0",
							)}
						>
							<Icon name="chevron-right" size={14} color="muted-foreground" />
						</View>
					</Button>

					<If when={advancedOpen()}>
						<Reveal
							testID="studio-advanced-dsp-body"
							distance={4}
							speed="fast"
							class="gap-3 rounded-(--radius) border border-border bg-muted/25 p-3"
						>
							{/* Auto-align switch */}
							<View class="flex-row items-center justify-between gap-3">
								<View class="min-w-0 flex-1 gap-0.5">
									<Text class="text-xs font-medium text-foreground">
										{t("auto_align_label")}
									</Text>
									<Text class="text-xs text-muted-foreground">
										{t("auto_align_hint")}
									</Text>
								</View>
								<Switch
									checked={studioStore.align()}
									disabled={studioStore.busy()}
									accessibilityLabel={t("auto_align_label")}
									testID="studio-align-switch"
									onChange={(checked) => studioStore.setAlign(checked)}
								/>
							</View>
						</Reveal>
					</If>
				</View>

				<Separator />

				{/* Output path */}
				<View class="gap-2">
					<Field
						label={t("output_file")}
						value={studioStore.outputPath()}
						placeholder="output_vocals.wav"
						help={t("output_name_hint")}
						error={outputError()}
						size="sm"
						disabled={studioStore.busy()}
						testID="studio-output-path-input"
						onChange={(val) => studioStore.setOutputPath(val, true)}
					/>

					<View class="flex-row items-center gap-1.5">
						<If when={platform.os !== "web"}>
							<Button
								variant="secondary"
								size="xs"
								icon="folder-open"
								label={t("output_browse")}
								disabled={studioStore.busy()}
								testID="studio-output-browse-btn"
								onPress={() => {
									void studioStore.pickOutputPath();
								}}
							/>
						</If>
						<IconButton
							icon="refresh"
							size="xs"
							variant="outline"
							disabled={studioStore.busy() || !studioStore.stagePath()}
							accessibilityLabel={t("output_reset")}
							tooltip={<Tooltip label={t("output_reset")} />}
							testID="studio-output-reset-btn"
							onPress={() => studioStore.resetOutputPathToDefault()}
						/>
					</View>

					<If
						when={
							studioStore.tracks() === "both" &&
							studioStore.backingPath().length > 0
						}
					>
						<View class="gap-1.5 rounded-(--radius-inset) border border-border/70 bg-well/80 px-2.5 py-2">
							<View class="flex-row items-center justify-between gap-2">
								<Text class="text-xs font-medium text-muted-foreground">
									{t("track_backing")}
								</Text>
								<View class="flex-row items-center gap-1">
									<If when={platform.os !== "web"}>
										<Button
											variant="ghost"
											size="xs"
											icon="folder-open"
											label={t("backing_browse")}
											disabled={studioStore.busy()}
											onPress={() => {
												void studioStore.pickBackingOutputPath();
											}}
										/>
									</If>
									<If when={studioStore.backingPathUserEdited()}>
										<IconButton
											icon="refresh"
											size="xs"
											variant="ghost"
											disabled={studioStore.busy()}
											accessibilityLabel={t("backing_reset")}
											tooltip={<Tooltip label={t("backing_reset")} />}
											onPress={() => studioStore.resetBackingPathToDefault()}
										/>
									</If>
								</View>
							</View>
							<View selectable>
								<Text class="truncate text-xs text-foreground">
									{studioStore.backingPath()}
								</Text>
							</View>
						</View>
					</If>
				</View>
			</CardContent>
		</Card>
	);
}
