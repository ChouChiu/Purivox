import {
	cleanup,
	createMotion,
	effect,
	List,
	openUrl,
	platform,
	reduceMotion,
	signal,
	Text,
	View,
} from "nsh";
import { purivoxNative } from "../../../shared/audio/nativeClient";
import { formatBytes, formatClock } from "../../../shared/format";
import { t } from "../../../shared/i18n";
import { mediaUserTokenSaved } from "../../../shared/store";
import {
	Alert,
	Badge,
	Button,
	confirmAlert,
	cx,
	Dialog,
	EmptyState,
	Icon,
	ListRow,
	MOTION_CLASS,
	MOTION_DISTANCE,
	MOTION_DURATION,
	MOTION_EASING,
	PhaseText,
	Progress,
	SearchInput,
	Select,
	Skeleton,
	type TabOption,
	Tabs,
} from "../../../ui";
import {
	cancelActiveDownload,
	type DownloadTab,
	deleteCachedTracks,
	downloadActiveTab,
	downloadBusy,
	downloadCache,
	downloadCacheFilter,
	downloadCancelling,
	downloadError,
	downloadFilteredCache,
	downloadIsUrl,
	downloadProgress,
	downloadQuery,
	downloadResults,
	downloadSelectedCachePaths,
	downloadSource,
	downloadStatusMessage,
	downloadTools,
	fetchDownloadUrl,
	refreshDownloadCache,
	refreshDownloadTools,
	runDownloadSearch,
	setDownloadActiveTab,
	setDownloadCacheFilter,
	setDownloadQuery,
	setDownloadSource,
	toggleSelectedCachePath,
} from "../state/downloadStore";

export type DownloadTarget = "stage" | "source";

const TAB_ORDER: readonly DownloadTab[] = ["local", "results", "cache"];

const _open = signal(false);
const _target = signal<DownloadTarget>("source");

/** Whether the unified Import Audio dialog is currently open. */
export const downloadDialogOpen = (): boolean => _open();

/** Target slot for tracks chosen in the Import Audio dialog. */
export const downloadDialogTarget = (): DownloadTarget => _target();

/** Opens the unified Import Audio dialog targeting either the stage recording or song sources. */
export function openDownloadDialog(
	target: DownloadTarget = "source",
	initialTab: DownloadTab = "local",
): void {
	_target.set(target);
	if (!downloadBusy()) {
		setDownloadActiveTab(platform.os !== "web" ? initialTab : "local");
	}
	_open.set(true);
	if (platform.os !== "web") {
		void refreshDownloadTools();
		void refreshDownloadCache();
	}
}

/** Closes the Import Audio dialog (or requests cooperative cancellation if busy). */
export function closeDownloadDialog(): void {
	if (downloadBusy()) {
		cancelActiveDownload();
		return;
	}
	_open.set(false);
}

export interface DownloadDialogProps {
	onSelectTracks?: (paths: string[], target: DownloadTarget) => void;
	onPickLocalFiles?: (target: DownloadTarget) => Promise<boolean> | boolean;
	onPickLocalFolder?: () => Promise<boolean> | boolean;
	onDropFiles?: (uris: string[], target: DownloadTarget) => void;
}

function parentFolderUrl(filePath: string): string {
	const normalized = filePath.replace(/\\/g, "/");
	const lastSlash = normalized.lastIndexOf("/");
	const folder = lastSlash > 0 ? normalized.slice(0, lastSlash) : normalized;
	return folder.startsWith("file://")
		? folder
		: `file://${folder.startsWith("/") ? folder : `/${folder}`}`;
}

/**
 * Unified Import Audio modal: local file/folder picker + drag-and-drop,
 * YouTube / YouTube Music search & fetch, and downloaded cache picker.
 */
export function DownloadDialog(props: DownloadDialogProps) {
	const isMulti = () => _target() === "source";
	const localDragging = signal(false);
	const tabMotion = createMotion();
	cleanup(() => tabMotion.stop());
	let lastTab: DownloadTab | null = null;

	effect(() => {
		const tab = downloadActiveTab();
		if (lastTab === null) {
			lastTab = tab;
			return;
		}
		if (lastTab === tab) return;
		const prevIdx = TAB_ORDER.indexOf(lastTab);
		const nextIdx = TAB_ORDER.indexOf(tab);
		const dir = nextIdx >= prevIdx ? 1 : -1;
		lastTab = tab;
		if (reduceMotion()) return;
		void tabMotion.play({
			duration: MOTION_DURATION.fast,
			easing: MOTION_EASING.settle,
			keyframes: {
				opacity: [0.4, 1],
				translateX: [dir * MOTION_DISTANCE.wave * 1.5, 0],
			},
		});
	});

	const submitCommand = () => {
		if (downloadBusy()) {
			cancelActiveDownload();
			return;
		}
		if (downloadIsUrl()) {
			void fetchDownloadUrl();
		} else {
			void runDownloadSearch();
		}
	};

	const folderPathCandidate = (): string | null => {
		const selected = downloadSelectedCachePaths();
		if (selected.length > 0) return selected[0];
		const cached = downloadCache();
		return cached.length > 0 ? cached[0].path : null;
	};

	const handleOpenFolder = () => {
		const candidate = folderPathCandidate();
		if (!candidate) return;
		if (platform.os !== "web" && purivoxNative.revealPath) {
			void purivoxNative.revealPath(candidate).catch(() => {
				void openUrl(parentFolderUrl(candidate)).catch(() => {
					// Ignore openUrl refusals in headless/restricted test hosts.
				});
			});
			return;
		}
		void openUrl(parentFolderUrl(candidate)).catch(() => {
			// Ignore openUrl refusals in headless/restricted test hosts.
		});
	};

	const handleDeleteSelected = async () => {
		const selected = downloadSelectedCachePaths();
		if (selected.length === 0) return;
		const confirmed = await confirmAlert({
			title: t("download_delete_title"),
			description: t("download_delete_desc"),
			confirmLabel: t("download_remove"),
			cancelLabel: t("cancel"),
			destructive: true,
		});
		if (!confirmed) return;
		await deleteCachedTracks(selected);
	};

	const handleUseSelected = () => {
		const selected = downloadSelectedCachePaths();
		if (selected.length === 0) return;
		const target = _target();
		const paths = isMulti() ? selected : selected.slice(0, 1);
		props.onSelectTracks?.(paths, target);
		_open.set(false);
	};

	const handlePickLocalFiles = async () => {
		const picked = await props.onPickLocalFiles?.(_target());
		if (picked) {
			_open.set(false);
		}
	};

	const handlePickLocalFolder = async () => {
		const picked = await props.onPickLocalFolder?.();
		if (picked) {
			_open.set(false);
		}
	};

	const tabItems = (): readonly TabOption<DownloadTab>[] => {
		if (platform.os === "web") {
			return [
				{
					value: "local",
					label: t("import_tab_local"),
					icon: "folder-open",
				},
			];
		}
		const cacheCount = downloadCache().length;
		return [
			{
				value: "local",
				label: t("import_tab_local"),
				icon: "folder-open",
			},
			{
				value: "results",
				label: t("download_tab_results"),
				icon: "search",
			},
			{
				value: "cache",
				label: t("download_tab_cache"),
				icon: "cloud-download",
				badge: cacheCount > 0 ? String(cacheCount) : undefined,
			},
		];
	};

	const sourceItems = () => [
		{ value: "youtube", title: t("download_source_youtube") },
		{ value: "ytmusic", title: t("download_source_ytmusic") },
		{ value: "appleMusic", title: t("download_source_apple_music") },
	];

	const showCacheActions = () => downloadActiveTab() === "cache";

	const renderStatusStrip = () => (
		<View class="shrink-0 gap-1 pt-0.5">
			<If when={downloadBusy() || downloadProgress() !== null}>
				<Progress
					value={downloadProgress()?.value ?? 0}
					indeterminate={downloadBusy() && downloadProgress() === null}
					accessibilityLabel={t("status_group")}
				/>
			</If>
			<View class="flex-row items-center justify-between gap-2">
				<View class="min-w-0 flex-1">
					<PhaseText
						text={downloadStatusMessage() || t("download_ready")}
						class={cx(
							"truncate text-xs",
							downloadError() ? "text-destructive" : "text-muted-foreground",
						)}
					/>
				</View>
				<If when={downloadSelectedCachePaths().length > 0}>
					<Badge
						label={String(downloadSelectedCachePaths().length)}
						variant="info"
					/>
				</If>
			</View>
		</View>
	);

	return (
		<Dialog
			open={_open()}
			onOpenChange={(next) => {
				if (!next && downloadBusy()) {
					cancelActiveDownload();
					return;
				}
				_open.set(next);
			}}
			onCancel={() => {
				if (downloadBusy()) cancelActiveDownload();
			}}
			closeOnEscape={!downloadBusy()}
			closeOnBackdropPress={!downloadBusy()}
			size="lg"
			title={t("import_audio")}
			description={isMulti() ? t("sources_title") : t("mr_audio_label")}
			testID="download-dialog"
			footer={
				<View class="min-h-9 w-full flex-row items-center justify-between gap-2">
					<View class="flex-row items-center gap-2">
						<If when={showCacheActions()}>
							<Button
								variant="outline"
								size="md"
								icon="folder-open"
								label={t("download_open_folder")}
								disabled={folderPathCandidate() === null}
								onPress={handleOpenFolder}
								testID="download-open-folder-btn"
							/>
							<Button
								variant="outline"
								size="md"
								icon="trash"
								label={t("download_remove")}
								disabled={
									downloadBusy() || downloadSelectedCachePaths().length === 0
								}
								onPress={() => void handleDeleteSelected()}
								testID="download-delete-btn"
							/>
						</If>
					</View>
					<View class="flex-row items-center gap-2">
						<Button
							variant="secondary"
							size="md"
							label={downloadBusy() ? t("download_stop") : t("close")}
							disabled={downloadCancelling()}
							onPress={closeDownloadDialog}
							testID="download-close-btn"
						/>
						<If when={showCacheActions()}>
							<Button
								variant="primary"
								size="md"
								icon="check"
								label={t("download_use")}
								disabled={
									downloadBusy() || downloadSelectedCachePaths().length === 0
								}
								onPress={handleUseSelected}
								testID="download-use-btn"
							/>
						</If>
					</View>
				</View>
			}
		>
			<View class="gap-3">
				<Tabs
					items={tabItems()}
					value={downloadActiveTab()}
					accessibilityLabel={t("import_audio")}
					testID="download-tabs"
					onChange={setDownloadActiveTab}
				/>

				<View class="h-80 overflow-hidden">
					<View style={tabMotion.style} class="min-h-0 flex-1">
						<If when={downloadActiveTab() === "local"}>
							<View
								testID="import-local-dropzone"
								onFileDragEnter={() => localDragging.set(true)}
								onFileDragLeave={() => localDragging.set(false)}
								onFileDrop={(e) => {
									localDragging.set(false);
									if (e.uris.length > 0) {
										props.onDropFiles?.(e.uris, _target());
										_open.set(false);
									}
								}}
								class={cx(
									"min-h-0 flex-1 items-center justify-center gap-4 rounded-(--radius) border border-dashed px-6 py-8",
									MOTION_CLASS.dropzone,
									localDragging()
										? "border-primary bg-accent"
										: "border-border bg-card",
								)}
							>
								<View
									class={cx(
										"size-12 items-center justify-center rounded-(--radius-lg) border",
										MOTION_CLASS.dropzone,
										localDragging()
											? "-translate-y-1 scale-105 border-primary bg-background shadow-sm"
											: "border-border bg-muted/40",
									)}
								>
									<Icon name="upload" size={22} color="primary" />
								</View>
								<View class="items-center gap-1">
									<Text class="text-center text-sm font-medium text-foreground">
										{t("import_local_title")}
									</Text>
									<Text class="text-center text-xs text-muted-foreground">
										{t("import_local_formats")}
									</Text>
								</View>
								<View class="flex-row flex-wrap items-center justify-center gap-2 pt-1">
									<Button
										variant="primary"
										size="md"
										icon="folder-open"
										label={t("import_choose_files")}
										testID="import-choose-files-btn"
										onPress={() => void handlePickLocalFiles()}
									/>
									<If when={isMulti()}>
										<Button
											variant="outline"
											size="md"
											icon="folder-plus"
											label={t("stage_add_folder")}
											testID="import-choose-folder-btn"
											onPress={() => void handlePickLocalFolder()}
										/>
									</If>
								</View>
							</View>
						</If>

						<If when={downloadActiveTab() === "results"}>
							<View class="min-h-0 flex-1 gap-2.5">
								<View class="flex-row items-center gap-2">
									<Select
										items={sourceItems()}
										value={downloadSource()}
										disabled={downloadBusy() || downloadIsUrl()}
										accessibilityLabel={t("download_search_source")}
										class="w-40 shrink-0"
										onChange={(val) =>
											setDownloadSource(
												val as "youtube" | "ytmusic" | "appleMusic",
											)
										}
									/>
									<SearchInput
										value={downloadQuery()}
										placeholder={t("download_input_hint")}
										disabled={downloadBusy()}
										accessibilityLabel={t("download_input_hint")}
										class="min-w-0 flex-1"
										onChange={setDownloadQuery}
										onSubmit={submitCommand}
										testID="download-query-input"
									/>
									<Button
										variant={downloadBusy() ? "destructive" : "secondary"}
										size="md"
										icon={
											downloadBusy()
												? "square"
												: downloadIsUrl()
													? "download"
													: "search"
										}
										label={
											downloadBusy()
												? t("download_stop")
												: downloadIsUrl()
													? t("download_fetch")
													: t("download_search")
										}
										disabled={downloadCancelling()}
										onPress={submitCommand}
										testID="download-submit-btn"
									/>
								</View>

								<If
									when={
										downloadSource() === "appleMusic" && !mediaUserTokenSaved()
									}
								>
									<Alert
										variant="info"
										description={t("apple_music_token_required")}
									/>
								</If>
								<If
									when={
										downloadSource() !== "appleMusic" &&
										downloadTools() &&
										!downloadTools()?.ytDlp
									}
								>
									<Alert
										variant="warning"
										description={t("download_tools_missing")}
									/>
								</If>
								<If
									when={
										downloadSource() !== "appleMusic" &&
										downloadTools()?.ytDlp &&
										!downloadTools()?.ffmpeg
									}
								>
									<Alert variant="info" description={t("download_no_ffmpeg")} />
								</If>

								<If
									when={downloadBusy() && downloadResults().length === 0}
									else={
										<If
											when={downloadResults().length > 0}
											else={
												<View class="flex-1 items-center justify-center rounded-(--radius) border border-border bg-card">
													<EmptyState
														icon="search"
														title={t("download_tab_results")}
														description={t("download_empty_results")}
														class="py-6"
													/>
												</View>
											}
										>
											<List
												each={downloadResults()}
												keyExtractor={(item) => item.url}
												estimatedItemSize={54}
												class="flex-1 rounded-(--radius) border border-border bg-card py-1.5 pr-3 pl-1.5"
											>
												{(item) => (
													<ListRow
														title={item().title || item().url}
														subtitle={item().credit || item().uploader}
														icon="music"
														trailing={
															<View class="flex-row items-center gap-2 pl-2">
																<Text class="text-xs tabular-nums text-muted-foreground">
																	{item().duration > 0
																		? formatClock(item().duration)
																		: "—"}
																</Text>
																<Button
																	variant="secondary"
																	size="sm"
																	icon="download"
																	label={t("download_fetch")}
																	disabled={downloadBusy()}
																	onPress={() =>
																		void fetchDownloadUrl(item().url)
																	}
																/>
															</View>
														}
														onPress={() => {
															if (!downloadBusy()) {
																void fetchDownloadUrl(item().url);
															}
														}}
													/>
												)}
											</List>
										</If>
									}
								>
									<View class="flex-1 gap-2 rounded-(--radius) border border-border bg-card p-3">
										<Skeleton class="h-11 w-full" />
										<Skeleton class="h-11 w-full" />
										<Skeleton class="h-11 w-full" />
										<Skeleton class="h-11 w-full" />
									</View>
								</If>
								{renderStatusStrip()}
							</View>
						</If>

						<If when={downloadActiveTab() === "cache"}>
							<View class="min-h-0 flex-1 gap-2">
								<View class="flex-row items-center gap-2">
									<SearchInput
										value={downloadCacheFilter()}
										placeholder={t("download_cache_search_hint")}
										size="sm"
										accessibilityLabel={t("download_cache_search_hint")}
										class="min-w-0 flex-1"
										onChange={setDownloadCacheFilter}
										testID="download-cache-filter"
									/>
									<If when={downloadCacheFilter().trim().length > 0}>
										<View class="shrink-0 rounded-full bg-muted px-2 py-0.5">
											<Text class="text-xs tabular-nums text-muted-foreground">
												{`${downloadFilteredCache().length} / ${downloadCache().length}`}
											</Text>
										</View>
									</If>
								</View>
								<If
									when={downloadFilteredCache().length > 0}
									else={
										<View class="flex-1 items-center justify-center rounded-(--radius) border border-border bg-card">
											<EmptyState
												icon="cloud-download"
												title={t("download_tab_cache")}
												description={t("download_empty_cache")}
												class="py-6"
											/>
										</View>
									}
								>
									<List
										each={downloadFilteredCache()}
										keyExtractor={(item) => item.path}
										estimatedItemSize={54}
										class="flex-1 rounded-(--radius) border border-border bg-card py-1.5 pr-3 pl-1.5"
									>
										{(item) => {
											const selected = () =>
												downloadSelectedCachePaths().includes(item().path);
											const uploader = () =>
												item().track.credit || item().track.uploader;
											return (
												<ListRow
													checkable
													title={item().track.title}
													subtitle={uploader()}
													selected={selected()}
													trailing={
														<View class="items-end gap-0.5 pl-2">
															<Text class="text-xs font-medium tabular-nums text-foreground">
																{formatClock(item().track.duration)}
															</Text>
															<Text class="text-xs tabular-nums text-muted-foreground">
																{formatBytes(item().size)}
															</Text>
														</View>
													}
													onPress={() =>
														toggleSelectedCachePath(item().path, isMulti())
													}
												/>
											);
										}}
									</List>
								</If>
								{renderStatusStrip()}
							</View>
						</If>
					</View>
				</View>
			</View>
		</Dialog>
	);
}
