import { batch, computed, signal } from "nsh";
import {
	createJobHandle,
	downloadsNative,
} from "../../../shared/audio/nativeClient";
import type {
	CachedTrack,
	DownloadSource,
	DownloadToolsStatus,
	JobHandleLike,
	ProgressEvent,
	TrackInfo,
} from "../../../shared/audio/types";
import { t, translateKey } from "../../../shared/i18n";
import {
	cookieBrowser,
	cookieKeyring,
	wrapperLiteUrl,
} from "../../../shared/store";

export type DownloadTab = "local" | "results" | "cache";

const DEFAULT_SEARCH_LIMIT = 15;

const _query = signal<string>("");
const _source = signal<DownloadSource>("youtube");
const _activeTab = signal<DownloadTab>("local");
const _results = signal<TrackInfo[]>([]);
const _cache = signal<CachedTrack[]>([]);
const _cacheFilter = signal<string>("");
const _selectedCachePaths = signal<string[]>([]);
const _busy = signal<boolean>(false);
const _cancelling = signal<boolean>(false);
const _progress = signal<ProgressEvent | null>(null);
const _statusMessage = signal<string>("");
const _error = signal<string | null>(null);
const _tools = signal<DownloadToolsStatus | null>(null);

let activeHandle: JobHandleLike | null = null;
let operationSeq = 0;

/** Current URL or search query text. */
export const downloadQuery = (): string => _query();

/** Service used by keyword search and URL fetching. */
export const downloadSource = (): DownloadSource => _source();

/** Whether search targets YouTube Music (`true`) or another source (`false`). */
export const downloadYoutubeMusic = (): boolean => _source() === "ytmusic";

/** Whether `url` points at an Apple Music song page. */
export function isAppleMusicUrl(url: string): boolean {
	return /^https?:\/\/(?:[\w-]+\.)*music\.apple\.com\//i.test(url.trim());
}

/** Whether the current query looks like a direct media URL. */
export const downloadIsUrl = computed<boolean>(() =>
	downloadsNative.looksLikeUrl(_query()),
);

/** Active tab in the Fetch Audio dialog. */
export const downloadActiveTab = (): DownloadTab => _activeTab();

/** Latest search results. */
export const downloadResults = (): TrackInfo[] => _results();

/** Cached/downloaded tracks index. */
export const downloadCache = (): CachedTrack[] => _cache();

/** Filter text for the Downloaded cache tab. */
export const downloadCacheFilter = (): string => _cacheFilter();

/** Cached tracks filtered by `downloadCacheFilter`. */
export const downloadFilteredCache = computed<CachedTrack[]>(() => {
	const needle = _cacheFilter().trim().toLowerCase();
	const items = _cache();
	if (!needle) return items;
	return items.filter((item) => {
		const haystack =
			`${item.track.title} ${item.track.credit} ${item.track.uploader} ${item.path}`.toLowerCase();
		return haystack.includes(needle);
	});
});

/** Selected cached file paths. */
export const downloadSelectedCachePaths = (): string[] => _selectedCachePaths();

/** Whether a search or fetch operation is currently running. */
export const downloadBusy = (): boolean => _busy();

/** Whether cancellation has been requested for the active fetch. */
export const downloadCancelling = (): boolean => _cancelling();

/** Most recent progress event from `Downloads.fetchTrack`. */
export const downloadProgress = (): ProgressEvent | null => _progress();

/** Human-readable status line for the modal footer. */
export const downloadStatusMessage = (): string => _statusMessage();

/** Last error message, if any. */
export const downloadError = (): string | null => _error();

/** Availability of `yt-dlp` and `ffmpeg` on PATH. */
export const downloadTools = (): DownloadToolsStatus | null => _tools();

export function setDownloadQuery(next: string): void {
	_query.set(next);
}

export function setDownloadYoutubeMusic(next: boolean): void {
	_source.set(next ? "ytmusic" : "youtube");
}

export function setDownloadSource(next: DownloadSource): void {
	if (next === "youtube" || next === "ytmusic" || next === "appleMusic") {
		_source.set(next);
	}
}

export function setDownloadActiveTab(next: DownloadTab): void {
	_activeTab.set(next);
}

export function setDownloadCacheFilter(next: string): void {
	_cacheFilter.set(next);
}

export function setSelectedCachePaths(paths: string[]): void {
	_selectedCachePaths.set([...paths]);
}

export function toggleSelectedCachePath(path: string, multi: boolean): void {
	_selectedCachePaths.update((current) => {
		if (!multi) {
			return current.length === 1 && current[0] === path ? [] : [path];
		}
		return current.includes(path)
			? current.filter((p) => p !== path)
			: [...current, path];
	});
}

function errorMessage(err: unknown): string {
	return err instanceof Error ? err.message : String(err);
}

/** Probes `yt-dlp` and `ffmpeg` availability. */
export async function refreshDownloadTools(): Promise<DownloadToolsStatus> {
	const status = await downloadsNative.toolsAvailable();
	_tools.set(status);
	return status;
}

/** Reloads the persisted downloads cache index. */
export async function refreshDownloadCache(): Promise<CachedTrack[]> {
	const items = await downloadsNative.listCache();
	_cache.set(items);
	return items;
}

/** Runs a keyword search against YouTube or YouTube Music. */
export async function runDownloadSearch(
	limit = DEFAULT_SEARCH_LIMIT,
): Promise<TrackInfo[]> {
	const text = _query().trim();
	if (!text) {
		_statusMessage.set(t("download_need_input"));
		return [];
	}
	if (_busy()) {
		_statusMessage.set(t("download_busy"));
		return [];
	}

	const seq = ++operationSeq;
	const handle = createJobHandle();
	activeHandle = handle;

	batch(() => {
		_busy.set(true);
		_cancelling.set(false);
		_error.set(null);
		_progress.set(null);
		_activeTab.set("results");
		_statusMessage.set(t("download_searching"));
	});

	try {
		let found: TrackInfo[];
		if (_source() === "appleMusic") {
			const hasToken = await downloadsNative
				.hasMediaUserToken()
				.catch(() => false);
			if (!hasToken) {
				_statusMessage.set(t("apple_music_token_required"));
				return [];
			}
			found = await downloadsNative.searchAppleMusic(text, limit, handle);
		} else {
			found = await downloadsNative.search(
				text,
				limit,
				downloadYoutubeMusic(),
				cookieBrowser(),
				cookieKeyring(),
				handle,
			);
		}
		if (seq !== operationSeq || handle.cancelled) {
			if (seq === operationSeq) _statusMessage.set(t("download_cancelled"));
			return [];
		}
		batch(() => {
			_results.set(found);
			_statusMessage.set(
				found.length > 0
					? t("download_results_found", { count: found.length })
					: t("download_no_results"),
			);
		});
		return found;
	} catch (err) {
		if (seq !== operationSeq) return [];
		if (handle.cancelled) {
			_statusMessage.set(t("download_cancelled"));
			return [];
		}
		const msg = errorMessage(err);
		batch(() => {
			_error.set(msg);
			_statusMessage.set(t("download_failed", { msg }));
		});
		return [];
	} finally {
		if (activeHandle === handle) activeHandle = null;
		handle.dispose();
		if (seq === operationSeq) {
			_busy.set(false);
			_cancelling.set(false);
		}
	}
}

/** Fetches a media URL into the local download cache with cooperative cancellation. */
export async function fetchDownloadUrl(
	urlOverride?: string,
): Promise<CachedTrack | null> {
	const targetUrl = (urlOverride ?? _query()).trim();
	if (!targetUrl) {
		_statusMessage.set(t("download_need_input"));
		return null;
	}
	if (_busy()) {
		_statusMessage.set(t("download_busy"));
		return null;
	}

	const seq = ++operationSeq;
	const handle = createJobHandle();
	activeHandle = handle;

	batch(() => {
		_busy.set(true);
		_cancelling.set(false);
		_error.set(null);
		_progress.set({ value: 0, key: "download_resolving", values: {} });
		_statusMessage.set(t("download_resolving"));
	});

	try {
		const existing = await downloadsNative.findCached(targetUrl);
		if (seq !== operationSeq || handle.cancelled) {
			_statusMessage.set(t("download_cancelled"));
			return null;
		}
		if (existing) {
			await refreshDownloadCache();
			batch(() => {
				_activeTab.set("cache");
				_selectedCachePaths.set([existing.path]);
				_statusMessage.set(t("download_already"));
			});
			return existing;
		}

		const onProgress = (event: ProgressEvent) => {
			if (seq !== operationSeq) return;
			batch(() => {
				_progress.set(event);
				_statusMessage.set(translateKey(event.key, event.values));
			});
		};
		let saved: CachedTrack;
		if (isAppleMusicUrl(targetUrl)) {
			const hasToken = await downloadsNative
				.hasMediaUserToken()
				.catch(() => false);
			if (!hasToken) {
				throw new Error(t("apple_music_token_required"));
			}
			saved = await downloadsNative.fetchAppleMusicTrack(
				targetUrl,
				wrapperLiteUrl(),
				handle,
				onProgress,
			);
		} else {
			saved = await downloadsNative.fetchTrack(
				targetUrl,
				cookieBrowser(),
				cookieKeyring(),
				handle,
				onProgress,
			);
		}

		if (seq !== operationSeq) return null;
		await refreshDownloadCache();
		batch(() => {
			_activeTab.set("cache");
			_selectedCachePaths.set([saved.path]);
			_progress.set({
				value: 100,
				key: "download_saved",
				values: { name: saved.track.title },
			});
			_statusMessage.set(t("download_saved", { name: saved.track.title }));
		});
		return saved;
	} catch (err) {
		if (seq !== operationSeq) return null;
		if (handle.cancelled) {
			_statusMessage.set(t("download_cancelled"));
			return null;
		}
		const msg = errorMessage(err);
		batch(() => {
			_error.set(msg);
			_statusMessage.set(t("download_failed", { msg }));
		});
		return null;
	} finally {
		if (activeHandle === handle) activeHandle = null;
		handle.dispose();
		if (seq === operationSeq) {
			_busy.set(false);
			_cancelling.set(false);
		}
	}
}

/** Requests cooperative cancellation of the currently running search or fetch. */
export function cancelActiveDownload(): void {
	if (activeHandle) {
		_cancelling.set(true);
		_statusMessage.set(t("download_stopping"));
		activeHandle.cancel();
		return;
	}
	if (_busy()) {
		operationSeq += 1;
		batch(() => {
			_busy.set(false);
			_cancelling.set(false);
			_statusMessage.set(t("download_cancelled"));
		});
	}
}

/** Deletes cached tracks from the index (and disk) and refreshes the cache list. */
export async function deleteCachedTracks(paths: string[]): Promise<number> {
	if (paths.length === 0) return 0;
	let removed = 0;
	for (const path of paths) {
		await downloadsNative.forgetCached(path, true);
		removed += 1;
	}
	await refreshDownloadCache();
	batch(() => {
		_selectedCachePaths.update((current) =>
			current.filter((p) => !paths.includes(p)),
		);
		_statusMessage.set(t("download_removed", { count: removed }));
	});
	return removed;
}

/** Resets all download store state (useful on modal close or in tests). */
export function resetDownloadStore(): void {
	if (activeHandle) {
		activeHandle.cancel();
		activeHandle.dispose();
		activeHandle = null;
	}
	operationSeq += 1;
	batch(() => {
		_query.set("");
		_source.set("youtube");
		_activeTab.set("local");
		_results.set([]);
		_cache.set([]);
		_cacheFilter.set("");
		_selectedCachePaths.set([]);
		_busy.set(false);
		_cancelling.set(false);
		_progress.set(null);
		_statusMessage.set("");
		_error.set(null);
		_tools.set(null);
	});
}
