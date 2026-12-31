import { platform, Text, View } from "nsh";
import { formatClock } from "../../../shared/format";
import { t, translateKey } from "../../../shared/i18n";
import {
	Alert,
	Button,
	cx,
	IconButton,
	MOTION_CLASS,
	PhaseText,
	Progress,
	Reveal,
	Tooltip,
} from "../../../ui";
import { studioStore } from "../state/studioStore";

/** Top studio action bar with primary/secondary/cancel buttons, progress bar, clock, and inline alerts. */
export function StatusBar() {
	const statusLine = (): string => {
		const phase = studioStore.phaseText();
		if (phase) return phase;
		const validation = studioStore.validationErrorKey();
		if (validation) return translateKey(validation);
		if (
			!studioStore.stagePath().trim() ||
			studioStore.sourcePaths().length === 0
		) {
			return t("status_idle_hint");
		}
		return t("ready");
	};

	const showProgress = (): boolean =>
		studioStore.busy() || studioStore.progress() > 0;

	const isIndeterminate = (): boolean =>
		studioStore.busy() && studioStore.progress() <= 0;

	return (
		<View
			testID="studio-status-bar"
			class={cx(
				"gap-2.5 rounded-(--radius-lg) border border-border bg-card px-4 py-3",
				MOTION_CLASS.theme,
			)}
		>
			<View class="flex-row flex-wrap items-center justify-between gap-3">
				{/* Left: live phase caption */}
				<View class="min-w-48 flex-1">
					<PhaseText
						text={statusLine()}
						class="truncate text-sm font-medium text-foreground"
					/>
				</View>

				{/* Right: recessed DAW timecode pill + action buttons */}
				<View class="flex-row flex-wrap items-center gap-2">
					<View class="min-w-22 items-center justify-center rounded-(--radius-inset) border border-border bg-muted/60 px-2.5 py-1">
						<Text
							testID="studio-elapsed-clock"
							class="text-xs tabular-nums text-foreground"
						>
							{formatClock(studioStore.elapsedSeconds(), true)}
						</Text>
					</View>

					<If when={studioStore.busy()}>
						<Reveal distance={4} speed="fast">
							<Button
								variant="destructive"
								size="md"
								icon="x"
								label={studioStore.cancelling() ? t("cancelling") : t("cancel")}
								disabled={studioStore.cancelling()}
								testID="studio-cancel-btn"
								onPress={() => studioStore.cancelJob()}
							/>
						</Reveal>
					</If>

					<Button
						variant="secondary"
						size="md"
						icon="search"
						label={t("stage_analyze")}
						loading={studioStore.jobKind() === "analyze"}
						disabled={!studioStore.canAnalyze()}
						testID="studio-analyze-btn"
						onPress={() => {
							void studioStore.runAnalyze();
						}}
					/>

					<Button
						variant="primary"
						size="md"
						icon="sparkles"
						label={t("start")}
						loading={studioStore.jobKind() === "isolate"}
						disabled={!studioStore.canIsolate()}
						testID="studio-isolate-btn"
						onPress={() => {
							void studioStore.runIsolate();
						}}
					/>
				</View>
			</View>

			{/* Full-width slim linear progress bar */}
			<If when={showProgress()}>
				<Reveal distance={4} speed="fast">
					<Progress
						value={studioStore.progress()}
						indeterminate={isIndeterminate()}
						accessibilityLabel={t("status_group")}
					/>
				</Reveal>
			</If>

			{/* Inline error alert */}
			<If when={studioStore.errorMessage()}>
				{(err) => (
					<Alert
						variant="destructive"
						title={t("err_title")}
						description={err()}
						action={
							<IconButton
								icon="x"
								size="xs"
								variant="ghost"
								accessibilityLabel={t("close")}
								tooltip={<Tooltip label={t("close")} />}
								onPress={() => studioStore.dismissError()}
							/>
						}
					/>
				)}
			</If>

			{/* Inline completion alert */}
			<If
				when={
					!studioStore.busy() && !studioStore.errorMessage()
						? studioStore.lastResult()
						: null
				}
			>
				{(result) => {
					const outPath = () => result().outputs[0] ?? studioStore.outputPath();
					return (
						<Alert
							variant="success"
							title={t("done_title")}
							description={t("done_status", { path: outPath() })}
							action={
								<View class="flex-row items-center gap-1">
									<Button
										variant="outline"
										size="xs"
										icon="folder-open"
										label={t("preview_reveal_folder")}
										onPress={() => {
											if (platform.os === "web") {
												for (const p of result().outputs) {
													studioStore.revealInFolder(p);
												}
											} else {
												studioStore.revealInFolder(outPath());
											}
										}}
									/>
									<IconButton
										icon="x"
										size="xs"
										variant="ghost"
										accessibilityLabel={t("close")}
										tooltip={<Tooltip label={t("close")} />}
										onPress={() => studioStore.dismissResult()}
									/>
								</View>
							}
						/>
					);
				}}
			</If>
		</View>
	);
}
