import { List, signal, Text, View } from "nsh";
import type { AudioProbe } from "../../../shared/audio/types";
import { COMMANDS, formatShortcut } from "../../../shared/commands";
import {
	basename,
	formatClock,
	formatSampleRate,
} from "../../../shared/format";
import { t } from "../../../shared/i18n";
import {
	Badge,
	Button,
	Card,
	CardContent,
	CardHeader,
	ContextMenu,
	confirmAlert,
	cx,
	EmptyState,
	Icon,
	IconButton,
	ListRow,
	MenuItem,
	MenuSeparator,
	MOTION_CLASS,
	Reveal,
	SearchInput,
	Tooltip,
} from "../../../ui";
import { type FetchTarget, studioStore } from "../state/studioStore";
import { formatChannels } from "../utils/formatters";

export interface InputsPanelProps {
	onOpenFetch?: (target: FetchTarget) => void;
}

function formatProbeSummary(probe: AudioProbe): string | null {
	if (!probe.supported) {
		return probe.error ?? null;
	}
	const parts: string[] = [];
	if (probe.durationSeconds > 0) {
		parts.push(formatClock(probe.durationSeconds));
	}
	if (probe.sampleRate > 0) {
		parts.push(formatSampleRate(probe.sampleRate));
	}
	if (probe.bitDepth > 0) {
		parts.push(`${probe.bitDepth}-bit`);
	}
	if (probe.channels > 0) {
		parts.push(formatChannels(probe.channels));
	}
	return parts.length > 0 ? parts.join(" · ") : null;
}

function formatSourceSubtitle(
	probe: AudioProbe | undefined,
): string | undefined {
	if (!probe) return undefined;
	if (!probe.supported) return probe.error ?? undefined;
	const parts: string[] = [];
	if (probe.durationSeconds > 0) {
		parts.push(formatClock(probe.durationSeconds));
	}
	if (probe.sampleRate > 0) {
		parts.push(formatSampleRate(probe.sampleRate));
	}
	return parts.length > 0 ? parts.join(" · ") : undefined;
}

/** Left-rail inputs section: Stage recording card and virtualized Song sources list. */
export function InputsPanel(props: InputsPanelProps) {
	const stageDragging = signal(false);
	const sourcesDragging = signal(false);
	const sourceFilter = signal("");

	const filteredSources = () => {
		const paths = studioStore.sourcePaths();
		if (paths.length <= 5) return paths;
		const q = sourceFilter().trim().toLowerCase();
		if (!q) return paths;
		return paths.filter(
			(p) =>
				basename(p).toLowerCase().includes(q) || p.toLowerCase().includes(q),
		);
	};

	const sourceMatchCount = (path: string) =>
		studioStore
			.clips()
			.filter((clip) => clip.kind !== "unmatched" && clip.source === path)
			.length;

	const sourceListHeightClass = (): string => {
		const count = filteredSources().length;
		if (count <= 1) return "h-16";
		if (count === 2) return "h-28";
		if (count === 3) return "h-44";
		if (count === 4) return "h-56";
		return "h-60";
	};

	const openFetch = (target: FetchTarget) => {
		if (props.onOpenFetch) {
			props.onOpenFetch(target);
		} else {
			studioStore.openFetchDialog(target);
		}
	};

	const handleClearAllSources = async () => {
		if (studioStore.busy() || studioStore.sourcePaths().length === 0) return;
		const confirmed = await confirmAlert({
			title: t("sources_clear_confirm_title"),
			description: t("sources_clear_confirm_body"),
			confirmLabel: t("sources_clear_all"),
			cancelLabel: t("cancel"),
			destructive: true,
		});
		if (confirmed) {
			studioStore.clearSources();
		}
	};

	return (
		<View class="gap-3">
			{/* Stage / live recording */}
			<Card testID="studio-stage-card">
				<CardHeader
					title={t("mr_audio_label")}
					trailing={
						<If when={studioStore.stagePath().length > 0}>
							<View class="flex-row items-center gap-1">
								<IconButton
									icon="folder-open"
									size="sm"
									variant="ghost"
									disabled={studioStore.busy()}
									accessibilityLabel={t("import_audio")}
									tooltip={
										<Tooltip
											label={t("import_audio")}
											shortcut={formatShortcut(COMMANDS.openStage.shortcut)}
										/>
									}
									onPress={() => openFetch("stage")}
								/>
								<IconButton
									icon="x"
									size="sm"
									variant="ghost"
									disabled={studioStore.busy()}
									accessibilityLabel={t("sources_remove")}
									tooltip={<Tooltip label={t("sources_remove")} />}
									onPress={() => studioStore.clearStageFile()}
								/>
							</View>
						</If>
					}
				/>
				<CardContent>
					<View
						onFileDragEnter={() => stageDragging.set(true)}
						onFileDragLeave={() => stageDragging.set(false)}
						onFileDrop={(e) => {
							stageDragging.set(false);
							if (!studioStore.busy() && e.uris.length > 0) {
								void studioStore.handleFileDropUris(e.uris, "stage");
							}
						}}
						class={cx(
							"rounded-(--radius) border",
							MOTION_CLASS.dropzone,
							stageDragging()
								? "border-primary bg-accent"
								: studioStore.stagePath()
									? "border-border bg-muted/40"
									: "border-dashed border-input bg-muted/30",
						)}
					>
						<If
							when={studioStore.stagePath().length > 0}
							else={
								<View class="items-center gap-2 px-3 py-3">
									<View
										class={cx(
											MOTION_CLASS.transform,
											stageDragging() ? "-translate-y-0.5 scale-110" : "",
										)}
									>
										<Icon
											name="file-audio"
											size={18}
											color={stageDragging() ? "primary" : "muted-foreground"}
										/>
									</View>
									<Text class="text-center text-xs text-muted-foreground">
										{t("stage_drop_hint")}
									</Text>
									<Button
										variant="secondary"
										size="xs"
										icon="plus"
										label={t("import_audio")}
										disabled={studioStore.busy()}
										testID="studio-pick-stage-btn"
										onPress={() => openFetch("stage")}
									/>
								</View>
							}
						>
							<ContextMenu
								trigger={
									<View class="gap-2 p-3">
										<View class="flex-row items-center gap-2">
											<Icon name="file-audio" size={16} color="primary" />
											<Text
												class="min-w-0 flex-1 truncate text-sm font-medium text-foreground"
												tooltip={<Tooltip label={studioStore.stagePath()} />}
											>
												{basename(studioStore.stagePath())}
											</Text>
										</View>
										<If when={studioStore.stageProbe()}>
											{(probe) => {
												const summary = () => formatProbeSummary(probe());
												return (
													<If when={summary()}>
														{(label) => (
															<Reveal
																distance={4}
																speed="fast"
																class="flex-row flex-wrap items-center gap-1.5"
															>
																<Badge
																	label={label()}
																	variant={
																		probe().supported ? "neutral" : "warning"
																	}
																/>
															</Reveal>
														)}
													</If>
												);
											}}
										</If>
									</View>
								}
							>
								<MenuItem
									label={t("sources_reveal")}
									icon="folder-open"
									onSelect={() =>
										studioStore.revealInFolder(studioStore.stagePath())
									}
								/>
								<MenuSeparator />
								<MenuItem
									label={t("sources_remove")}
									icon="trash"
									destructive
									disabled={studioStore.busy()}
									onSelect={() => studioStore.clearStageFile()}
								/>
							</ContextMenu>
						</If>
					</View>
				</CardContent>
			</Card>

			{/* Song sources */}
			<Card testID="studio-sources-card">
				<CardHeader
					title={t("sources_title")}
					trailing={
						<View class="flex-row items-center gap-1.5">
							<Badge
								label={String(studioStore.sourcePaths().length)}
								variant="neutral"
							/>
							<IconButton
								icon="trash"
								size="xs"
								variant="ghost"
								disabled={
									studioStore.busy() || studioStore.sourcePaths().length === 0
								}
								accessibilityLabel={t("sources_clear_all")}
								tooltip={<Tooltip label={t("sources_clear_all")} />}
								testID="studio-clear-sources-btn"
								onPress={() => {
									void handleClearAllSources();
								}}
							/>
						</View>
					}
				/>
				<CardContent class="gap-2">
					{/* Unified import entry */}
					<Button
						variant="secondary"
						size="xs"
						icon="plus"
						label={t("import_audio")}
						disabled={studioStore.busy()}
						testID="studio-add-sources-btn"
						class="w-full"
						onPress={() => openFetch("source")}
					/>

					{/* Filter box when multiple sources are loaded */}
					<If when={studioStore.sourcePaths().length > 5}>
						<SearchInput
							size="xs"
							value={sourceFilter()}
							placeholder={t("sources_filter_placeholder")}
							accessibilityLabel={t("sources_filter_placeholder")}
							onChange={(val) => sourceFilter.set(val)}
						/>
					</If>

					{/* Virtualized sources list / dropzone */}
					<View
						onFileDragEnter={() => sourcesDragging.set(true)}
						onFileDragLeave={() => sourcesDragging.set(false)}
						onFileDrop={(e) => {
							sourcesDragging.set(false);
							if (!studioStore.busy() && e.uris.length > 0) {
								void studioStore.handleFileDropUris(e.uris, "source");
							}
						}}
						class={cx(
							"rounded-(--radius) border",
							MOTION_CLASS.dropzone,
							sourcesDragging()
								? "border-primary bg-accent"
								: "border-border bg-background/50",
						)}
					>
						<If when={studioStore.sourcePaths().length > 0}>
							<List
								each={filteredSources()}
								keyExtractor={(p) => p}
								estimatedItemSize={52}
								class={cx("p-1 pr-2", sourceListHeightClass())}
							>
								{(path) => {
									const probe = () => studioStore.sourceProbes()[path()];
									const isSelected = () =>
										studioStore.selectedSourcePath() === path();
									const matchCount = () => sourceMatchCount(path());
									return (
										<ContextMenu
											trigger={
												<ListRow
													icon="music"
													title={basename(path())}
													subtitle={formatSourceSubtitle(probe())}
													selected={isSelected()}
													onPress={() =>
														studioStore.setSelectedSourcePath(path())
													}
													trailing={
														<View class="flex-row items-center gap-1.5">
															<If when={studioStore.analysis() !== null}>
																<Badge
																	label={
																		matchCount() > 0
																			? t("sources_matched_badge", {
																					count: matchCount(),
																				})
																			: t("sources_unmatched_badge")
																	}
																	variant={
																		matchCount() > 0 ? "primary" : "warning"
																	}
																/>
															</If>
															<IconButton
																icon="x"
																size="xs"
																variant="ghost"
																disabled={studioStore.busy()}
																accessibilityLabel={t("sources_remove")}
																onPress={() =>
																	studioStore.removeSourceFile(path())
																}
															/>
														</View>
													}
												/>
											}
										>
											<MenuItem
												label={t("sources_reveal")}
												icon="folder-open"
												onSelect={() => studioStore.revealInFolder(path())}
											/>
											<MenuSeparator />
											<MenuItem
												label={t("sources_remove")}
												icon="trash"
												destructive
												disabled={studioStore.busy()}
												onSelect={() => studioStore.removeSourceFile(path())}
											/>
										</ContextMenu>
									);
								}}
							</List>
						</If>
						<If when={studioStore.sourcePaths().length === 0}>
							<EmptyState
								icon="music"
								title={t("sources_empty_title")}
								description={t("sources_empty_desc")}
								class="py-3"
							/>
						</If>
					</View>
				</CardContent>
			</Card>
		</View>
	);
}
