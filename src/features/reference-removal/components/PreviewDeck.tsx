import { keymap, Text, View } from "nsh";
import type { TrackSlot } from "../../../shared/audio/types";
import { formatClock } from "../../../shared/format";
import { t } from "../../../shared/i18n";
import {
	Button,
	cx,
	GlyphSwap,
	Icon,
	IconButton,
	LevelMeter,
	MOTION_CLASS,
	Reveal,
	SegmentedControl,
	Slider,
	type TabOption,
	Tooltip,
} from "../../../ui";
import { studioStore } from "../state/studioStore";

const SEEK_STEP_SECONDS = 5;

export interface PreviewDeckProps {
	/** Whether the Studio workspace is currently active/visible. */
	active?: boolean;
}

/**
 * Synchronized A/B/C preview deck with primary-first track switcher
 * (`Live vocal | Backing | Original stage`), loop-selected-clip toggle,
 * Play/Pause icon swap, DAW keyboard shortcuts, scrubber, and volume.
 */
export function PreviewDeck(props: PreviewDeckProps) {
	const isActive = () => props.active ?? true;

	// DAW preview shortcuts active only while Studio is visible and not typing in an input.
	keymap.bind(
		{
			space: () => {
				if (isActive() && studioStore.playerLoaded()) {
					studioStore.togglePlayback();
				}
			},
			left: () => {
				if (isActive() && studioStore.playerLoaded()) {
					studioStore.nudgePreview(-SEEK_STEP_SECONDS);
				}
			},
			right: () => {
				if (isActive() && studioStore.playerLoaded()) {
					studioStore.nudgePreview(SEEK_STEP_SECONDS);
				}
			},
			"1": () => {
				if (isActive() && studioStore.availableTracks().includes("vocal")) {
					studioStore.setActiveTrack("vocal");
				}
			},
			"2": () => {
				if (isActive() && studioStore.availableTracks().includes("backing")) {
					studioStore.setActiveTrack("backing");
				}
			},
			"3": () => {
				if (isActive() && studioStore.availableTracks().includes("stage")) {
					studioStore.setActiveTrack("stage");
				}
			},
			"[": () => {
				if (isActive() && studioStore.playerLoaded()) {
					studioStore.setLoopStartAtPlayhead();
				}
			},
			"]": () => {
				if (isActive() && studioStore.playerLoaded()) {
					studioStore.setLoopEndAtPlayhead();
				}
			},
		},
		{ when: "notEditing" },
	);

	// Primary-first order per DESIGN.md §6.3: Live vocal | Backing | Original stage
	const trackItems = (): readonly TabOption<TrackSlot>[] => {
		const available = studioStore.availableTracks();
		return [
			{
				value: "vocal",
				label: t("preview_track_vocal"),
				disabled: !available.includes("vocal"),
			},
			{
				value: "backing",
				label: t("preview_track_backing"),
				disabled: !available.includes("backing"),
			},
			{
				value: "stage",
				label: t("preview_track_stage"),
				disabled: !available.includes("stage"),
			},
		];
	};

	const revealTarget = (): string | null => {
		const res = studioStore.lastResult();
		if (res && res.outputs.length > 0) return res.outputs[0];
		return studioStore.stagePath() || null;
	};

	const canLoopSelectedClip = (): boolean => {
		const clip = studioStore.selectedClip();
		return clip !== null && clip.stageEnd > clip.stageStart;
	};

	const toggleLoopClip = () => {
		const clip = studioStore.selectedClip();
		if (!clip || clip.stageEnd <= clip.stageStart) {
			studioStore.setLoopEnabled(false, null);
			return;
		}
		studioStore.setLoopEnabled(!studioStore.loopEnabled(), [
			clip.stageStart,
			clip.stageEnd,
		]);
	};

	return (
		<View
			testID="studio-preview-deck"
			class={cx(
				"gap-2.5 rounded-(--radius-lg) border border-border bg-card px-4 py-2.5",
				MOTION_CLASS.theme,
			)}
		>
			<If
				when={studioStore.playerLoaded()}
				else={
					<View class="min-h-10 flex-row items-center justify-between gap-3">
						<View class="min-w-0 flex-1 flex-row items-center gap-2.5">
							<View class="size-8 shrink-0 items-center justify-center rounded-(--radius) border border-border bg-muted/50">
								<Icon name="play" size={14} color="muted-foreground" />
							</View>
							<Text class="min-w-0 flex-1 truncate text-xs text-muted-foreground">
								{t("preview_empty")}
							</Text>
						</View>
						<View class="shrink-0 rounded-(--radius-inset) border border-border/70 bg-muted/40 px-2.5 py-1">
							<Text class="text-xs tabular-nums text-muted-foreground">
								00:00 / 00:00
							</Text>
						</View>
					</View>
				}
			>
				<Reveal distance={4} speed="fast" class="gap-2.5">
					{/* Top row: primary-first A/B/C switcher + stereo level meter + loop clip + reveal folder */}
					<View class="flex-row flex-wrap items-center justify-between gap-2">
						<View class="flex-row items-center gap-2.5">
							<SegmentedControl
								items={trackItems()}
								value={studioStore.activeTrack()}
								size="sm"
								accessibilityLabel={t("preview_title")}
								testID="studio-preview-track-switch"
								onChange={(slot) => studioStore.setActiveTrack(slot)}
							/>
							<LevelMeter
								left={studioStore.levelLeft()}
								right={studioStore.levelRight()}
								playing={studioStore.playing()}
								accessibilityLabel={t("preview_meter_label")}
								testID="studio-preview-level-meter"
							/>
						</View>

						<View class="flex-row items-center gap-1.5">
							<If
								when={
									studioStore.loopEnabled() ? studioStore.loopRange() : null
								}
							>
								{(range) => (
									<View class="flex-row items-center gap-1 rounded-(--radius-inset) border border-primary/40 bg-accent px-2 py-0.5">
										<Text class="text-xs tabular-nums text-accent-foreground">
											{`${formatClock(range()[0])} - ${formatClock(range()[1])}`}
										</Text>
										<IconButton
											icon="x"
											size="xs"
											variant="ghost"
											accessibilityLabel={t("preview_clear_loop")}
											tooltip={<Tooltip label={t("preview_clear_loop")} />}
											onPress={() => studioStore.setLoopEnabled(false, null)}
										/>
									</View>
								)}
							</If>
							<Button
								variant={studioStore.loopEnabled() ? "primary" : "outline"}
								size="xs"
								icon="repeat"
								label={t("preview_loop_clip")}
								disabled={!canLoopSelectedClip()}
								testID="studio-preview-loop-btn"
								onPress={toggleLoopClip}
							/>
							<If when={revealTarget()}>
								{(target) => (
									<IconButton
										icon="folder-open"
										size="sm"
										variant="ghost"
										accessibilityLabel={t("preview_reveal_folder")}
										tooltip={<Tooltip label={t("preview_reveal_folder")} />}
										onPress={() => studioStore.revealInFolder(target())}
									/>
								)}
							</If>
						</View>
					</View>

					{/* Transport + scrubber + volume */}
					<View class="flex-row flex-wrap items-center gap-3">
						<View class="flex-row items-center gap-1">
							<IconButton
								icon="skip-back"
								size="sm"
								variant="ghost"
								accessibilityLabel={t("preview_back_5s")}
								tooltip={
									<Tooltip
										label={t("preview_back_5s")}
										shortcut={keymap.label("left")}
									/>
								}
								onPress={() => studioStore.nudgePreview(-SEEK_STEP_SECONDS)}
							/>
							<Button
								variant="primary"
								size="sm"
								testID="studio-preview-play-btn"
								onPress={() => studioStore.togglePlayback()}
							>
								<GlyphSwap
									name={studioStore.playing() ? "pause" : "play"}
									size={14}
									color="primary-foreground"
								/>
								<Text class="text-xs font-medium text-primary-foreground">
									{studioStore.playing()
										? t("preview_pause")
										: t("preview_play")}
								</Text>
							</Button>
							<IconButton
								icon="square"
								size="sm"
								variant="outline"
								accessibilityLabel={t("preview_stop")}
								tooltip={<Tooltip label={t("preview_stop")} />}
								testID="studio-preview-stop-btn"
								onPress={() => studioStore.stopPreview()}
							/>
							<IconButton
								icon="skip-forward"
								size="sm"
								variant="ghost"
								accessibilityLabel={t("preview_fwd_5s")}
								tooltip={
									<Tooltip
										label={t("preview_fwd_5s")}
										shortcut={keymap.label("right")}
									/>
								}
								onPress={() => studioStore.nudgePreview(SEEK_STEP_SECONDS)}
							/>
						</View>

						{/* Scrubber + tabular clock */}
						<View class="min-w-44 flex-1 flex-row items-center gap-2.5">
							<Slider
								value={studioStore.positionSeconds()}
								min={0}
								max={Math.max(1, studioStore.durationSeconds())}
								step={0.1}
								accessibilityLabel={t("preview_seek")}
								testID="studio-preview-seek-slider"
								class="min-w-0 flex-1"
								onChange={(sec) => studioStore.seekPreview(sec)}
							/>
							<Text
								testID="studio-preview-clock"
								class="w-24 shrink-0 text-right text-xs tabular-nums text-muted-foreground"
							>
								{`${formatClock(studioStore.positionSeconds())} / ${formatClock(studioStore.durationSeconds())}`}
							</Text>
						</View>

						{/* Volume + mute */}
						<View class="flex-row items-center gap-1.5">
							<Button
								variant="ghost"
								size="sm"
								accessibilityLabel={
									studioStore.muted() ? t("preview_unmute") : t("preview_mute")
								}
								tooltip={
									<Tooltip
										label={
											studioStore.muted()
												? t("preview_unmute")
												: t("preview_mute")
										}
									/>
								}
								testID="studio-preview-mute-btn"
								class="size-6 shrink-0 px-0"
								onPress={() => studioStore.toggleMute()}
							>
								<GlyphSwap
									name={studioStore.muted() ? "volume-x" : "volume-2"}
									size={14}
									color="foreground"
								/>
							</Button>
							<Slider
								value={
									studioStore.muted()
										? 0
										: Math.round(studioStore.volume() * 100)
								}
								min={0}
								max={100}
								step={1}
								accessibilityLabel={t("preview_volume")}
								testID="studio-preview-volume-slider"
								class="w-24"
								onChange={(pct) => {
									if (studioStore.muted() && pct > 0) {
										studioStore.toggleMute();
									}
									studioStore.setVolume(pct / 100);
								}}
							/>
						</View>
					</View>
				</Reveal>
			</If>
		</View>
	);
}
