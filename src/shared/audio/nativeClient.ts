import { platform } from "nsh";
import {
	AudioPlayer,
	Downloads,
	JobHandle,
	type ProgressEvent as NativeProgressEvent,
	Purivox,
} from "purivox-native";
import type {
	AudioPlayerLike,
	AudioProbe,
	CachedTrack,
	CookieBrowser,
	CookieKeyring,
	DownloadsApi,
	DownloadToolsStatus,
	IsolationRequest,
	IsolationResult,
	JobHandleLike,
	OutputTracks,
	ProgressEvent,
	PurivoxApi,
	StageAnalysis,
	TimelineClip,
	TrackInfo,
	WaveformPeaks,
	WorkerBlockRequest,
} from "./types";
import { createWebAudioPlayer } from "./webAudioPlayer";

export interface NativeAdapter {
	purivox?: Partial<PurivoxApi>;
	downloads?: Partial<DownloadsApi>;
	createJobHandle?: () => JobHandleLike;
	createAudioPlayer?: () => AudioPlayerLike;
}

let testAdapter: NativeAdapter | null = null;

/** Overrides the native bridge in tests; pass `null` to restore live Rust calls. */
export function setNativeAdapter(adapter: NativeAdapter | null): void {
	testAdapter = adapter;
}

function normalizeProgressValues(raw: unknown): Record<string, string> {
	if (typeof raw !== "object" || raw === null) return {};
	const out: Record<string, string> = {};
	for (const [k, v] of Object.entries(raw)) {
		if (v !== undefined && v !== null) {
			out[k] = String(v);
		}
	}
	return out;
}

function normalizeProgressEvent(event: NativeProgressEvent): ProgressEvent {
	return {
		value: event.value,
		key: event.key,
		values: normalizeProgressValues(event.values),
	};
}

const nativeHandleBridge = new WeakMap<JobHandleLike, JobHandle>();

function asNativeJobHandle(handle: JobHandleLike): JobHandle {
	if (handle instanceof JobHandle) return handle;
	const existing = nativeHandleBridge.get(handle);
	if (existing) {
		if (handle.cancelled) existing.cancel();
		return existing;
	}
	const native = new JobHandle();
	if (handle.cancelled) native.cancel();
	const originalCancel = handle.cancel.bind(handle);
	const originalDispose = handle.dispose.bind(handle);
	handle.cancel = () => {
		originalCancel();
		native.cancel();
	};
	handle.dispose = () => {
		nativeHandleBridge.delete(handle);
		originalDispose();
		native.dispose();
	};
	nativeHandleBridge.set(handle, native);
	return native;
}

/** Creates a cooperative cancellation handle backed by `purivox-native::JobHandle`. */
export function createJobHandle(): JobHandleLike {
	if (testAdapter?.createJobHandle) return testAdapter.createJobHandle();
	return new JobHandle();
}

/** Creates a synchronized A/B/C audio player backed by Web Audio on web or `purivox-native::AudioPlayer` on desktop. */
export function createAudioPlayer(): AudioPlayerLike {
	if (testAdapter?.createAudioPlayer) return testAdapter.createAudioPlayer();
	if (platform.os === "web") return createWebAudioPlayer();
	return new AudioPlayer();
}

/** Direct typed facade over `purivox-native`'s `Purivox` module. */
export const purivoxNative: PurivoxApi = {
	version(): string {
		return testAdapter?.purivox?.version
			? testAdapter.purivox.version()
			: Purivox.version();
	},

	setLogLevel(level: string): void {
		if (testAdapter?.purivox?.setLogLevel) {
			testAdapter.purivox.setLogLevel(level);
			return;
		}
		const nativeSet = (
			Purivox as unknown as { setLogLevel?: (lvl: string) => void }
		).setLogLevel;
		nativeSet?.(level);
	},

	pickFiles(
		title: string | null,
		multiple: boolean,
		filterName: string | null,
		extensions: string[],
	): Promise<string[]> {
		if (testAdapter?.purivox?.pickFiles) {
			return testAdapter.purivox.pickFiles(
				title,
				multiple,
				filterName,
				extensions,
			);
		}
		return Purivox.pickFiles(title, multiple, filterName, extensions);
	},

	pickFolder(title: string | null): Promise<string | null> {
		if (testAdapter?.purivox?.pickFolder) {
			return testAdapter.purivox.pickFolder(title);
		}
		return Purivox.pickFolder(title);
	},

	pickSavePath(
		title: string | null,
		defaultName: string | null,
		filterName: string | null,
		extensions: string[],
	): Promise<string | null> {
		if (testAdapter?.purivox?.pickSavePath) {
			return testAdapter.purivox.pickSavePath(
				title,
				defaultName,
				filterName,
				extensions,
			);
		}
		return Purivox.pickSavePath(title, defaultName, filterName, extensions);
	},

	revealPath(path: string): Promise<void> {
		if (testAdapter?.purivox?.revealPath) {
			return testAdapter.purivox.revealPath(path);
		}
		return Purivox.revealPath(path);
	},

	registerVirtualFile(path: string, bytes: Uint8Array): void {
		if (testAdapter?.purivox?.registerVirtualFile) {
			testAdapter.purivox.registerVirtualFile(path, bytes);
			return;
		}
		const nativeFn = (
			Purivox as unknown as {
				registerVirtualFile?: (p: string, b: Uint8Array) => void;
			}
		).registerVirtualFile;
		nativeFn?.(path, bytes);
	},

	readVirtualFile(path: string): Uint8Array {
		if (testAdapter?.purivox?.readVirtualFile) {
			return testAdapter.purivox.readVirtualFile(path);
		}
		const nativeFn = (
			Purivox as unknown as {
				readVirtualFile?: (p: string) => Uint8Array;
			}
		).readVirtualFile;
		if (!nativeFn) {
			throw new Error("readVirtualFile is unavailable");
		}
		return nativeFn(path);
	},

	virtualFileSize(path: string): number | null {
		if (testAdapter?.purivox?.virtualFileSize) {
			return testAdapter.purivox.virtualFileSize(path);
		}
		const nativeFn = (
			Purivox as unknown as {
				virtualFileSize?: (p: string) => number | null;
			}
		).virtualFileSize;
		return nativeFn ? nativeFn(path) : null;
	},

	readVirtualFileChunk(
		path: string,
		offset: number,
		length: number,
	): Uint8Array {
		if (testAdapter?.purivox?.readVirtualFileChunk) {
			return testAdapter.purivox.readVirtualFileChunk(path, offset, length);
		}
		const nativeFn = (
			Purivox as unknown as {
				readVirtualFileChunk?: (
					p: string,
					off: number,
					len: number,
				) => Uint8Array;
			}
		).readVirtualFileChunk;
		if (!nativeFn) {
			throw new Error("readVirtualFileChunk is unavailable");
		}
		return nativeFn(path, offset, length);
	},

	removeVirtualFile(path: string): boolean {
		if (testAdapter?.purivox?.removeVirtualFile) {
			return testAdapter.purivox.removeVirtualFile(path);
		}
		const nativeFn = (
			Purivox as unknown as {
				removeVirtualFile?: (p: string) => boolean;
			}
		).removeVirtualFile;
		return nativeFn ? nativeFn(path) : false;
	},

	setWebWorkerPool(
		concurrency: number,
		onDispatch: (request: WorkerBlockRequest) => void,
	): void {
		if (testAdapter?.purivox?.setWebWorkerPool) {
			testAdapter.purivox.setWebWorkerPool(concurrency, onDispatch);
			return;
		}
		const nativeFn = (
			Purivox as unknown as {
				setWebWorkerPool?: (
					c: number,
					cb: (req: WorkerBlockRequest) => void,
				) => void;
			}
		).setWebWorkerPool;
		nativeFn?.(concurrency, onDispatch);
	},

	clearWebWorkerPool(): void {
		if (testAdapter?.purivox?.clearWebWorkerPool) {
			testAdapter.purivox.clearWebWorkerPool();
			return;
		}
		const nativeFn = (
			Purivox as unknown as {
				clearWebWorkerPool?: () => void;
			}
		).clearWebWorkerPool;
		nativeFn?.();
	},

	completeWebWorkerBlock(id: number, result: Uint8Array): void {
		if (testAdapter?.purivox?.completeWebWorkerBlock) {
			testAdapter.purivox.completeWebWorkerBlock(id, result);
			return;
		}
		const nativeFn = (
			Purivox as unknown as {
				completeWebWorkerBlock?: (jobId: number, bytes: Uint8Array) => void;
			}
		).completeWebWorkerBlock;
		nativeFn?.(id, result);
	},

	failWebWorkerBlock(id: number, error: string): void {
		if (testAdapter?.purivox?.failWebWorkerBlock) {
			testAdapter.purivox.failWebWorkerBlock(id, error);
			return;
		}
		const nativeFn = (
			Purivox as unknown as {
				failWebWorkerBlock?: (jobId: number, msg: string) => void;
			}
		).failWebWorkerBlock;
		nativeFn?.(id, error);
	},

	validateJob(req: IsolationRequest): string | null {
		return testAdapter?.purivox?.validateJob
			? testAdapter.purivox.validateJob(req)
			: Purivox.validateJob(req);
	},

	plannedOutputs(output: string, tracks: OutputTracks): string[] {
		return testAdapter?.purivox?.plannedOutputs
			? testAdapter.purivox.plannedOutputs(output, tracks)
			: Purivox.plannedOutputs(output, tracks);
	},

	defaultOutputPath(stage: string, tracks: OutputTracks): string {
		return testAdapter?.purivox?.defaultOutputPath
			? testAdapter.purivox.defaultOutputPath(stage, tracks)
			: Purivox.defaultOutputPath(stage, tracks);
	},

	probeAudio(path: string): Promise<AudioProbe> {
		return testAdapter?.purivox?.probeAudio
			? testAdapter.purivox.probeAudio(path)
			: Purivox.probeAudio(path);
	},

	computeWaveform(
		path: string,
		buckets: number,
		handle?: JobHandleLike | null,
	): Promise<WaveformPeaks> {
		if (testAdapter?.purivox?.computeWaveform) {
			return testAdapter.purivox.computeWaveform(path, buckets, handle);
		}
		const nativeCompute = Purivox.computeWaveform as (
			path: string,
			buckets: number,
			handle?: JobHandle | null,
		) => Promise<WaveformPeaks>;
		return handle
			? nativeCompute(path, buckets, asNativeJobHandle(handle))
			: nativeCompute(path, buckets);
	},

	analyzeStage(
		req: IsolationRequest,
		handle: JobHandleLike,
		onProgress: (event: ProgressEvent) => void,
	): Promise<StageAnalysis> {
		if (testAdapter?.purivox?.analyzeStage) {
			return testAdapter.purivox.analyzeStage(req, handle, onProgress);
		}
		return Purivox.analyzeStage(req, asNativeJobHandle(handle), (event) =>
			onProgress(normalizeProgressEvent(event)),
		);
	},

	runIsolation(
		req: IsolationRequest,
		handle: JobHandleLike,
		onProgress: (event: ProgressEvent) => void,
	): Promise<IsolationResult> {
		if (testAdapter?.purivox?.runIsolation) {
			return testAdapter.purivox.runIsolation(req, handle, onProgress);
		}
		return Purivox.runIsolation(req, asNativeJobHandle(handle), (event) =>
			onProgress(normalizeProgressEvent(event)),
		);
	},

	addManualClip(analysis: StageAnalysis, clip: TimelineClip): StageAnalysis {
		return testAdapter?.purivox?.addManualClip
			? testAdapter.purivox.addManualClip(analysis, clip)
			: Purivox.addManualClip(analysis, clip);
	},

	removeManualClip(analysis: StageAnalysis, index: number): StageAnalysis {
		return testAdapter?.purivox?.removeManualClip
			? testAdapter.purivox.removeManualClip(analysis, index)
			: Purivox.removeManualClip(analysis, index);
	},

	editClip(
		analysis: StageAnalysis,
		index: number,
		enabled?: boolean | null,
		stageStart?: number | null,
		stageEnd?: number | null,
		sourceStart?: number | null,
		sourceEnd?: number | null,
	): StageAnalysis {
		if (testAdapter?.purivox?.editClip) {
			return testAdapter.purivox.editClip(
				analysis,
				index,
				enabled,
				stageStart,
				stageEnd,
				sourceStart,
				sourceEnd,
			);
		}
		return Purivox.editClip(
			analysis,
			index,
			enabled,
			stageStart,
			stageEnd,
			sourceStart,
			sourceEnd,
		);
	},
};

/** Direct typed facade over `purivox-native`'s `Downloads` module. */
export const downloadsNative: DownloadsApi = {
	looksLikeUrl(text: string): boolean {
		return testAdapter?.downloads?.looksLikeUrl
			? testAdapter.downloads.looksLikeUrl(text)
			: Downloads.looksLikeUrl(text);
	},

	toolsAvailable(): Promise<DownloadToolsStatus> {
		return testAdapter?.downloads?.toolsAvailable
			? testAdapter.downloads.toolsAvailable()
			: Downloads.toolsAvailable();
	},

	listCache(): Promise<CachedTrack[]> {
		return testAdapter?.downloads?.listCache
			? testAdapter.downloads.listCache()
			: Downloads.listCache();
	},

	findCached(url: string): Promise<CachedTrack | null> {
		return testAdapter?.downloads?.findCached
			? testAdapter.downloads.findCached(url)
			: Downloads.findCached(url);
	},

	forgetCached(path: string, deleteFile: boolean): Promise<void> {
		return testAdapter?.downloads?.forgetCached
			? testAdapter.downloads.forgetCached(path, deleteFile)
			: Downloads.forgetCached(path, deleteFile);
	},

	search(
		query: string,
		limit: number,
		youtubeMusic: boolean,
		cookies: CookieBrowser,
		keyring: CookieKeyring,
		handle?: JobHandleLike | null,
	): Promise<TrackInfo[]> {
		if (testAdapter?.downloads?.search) {
			return testAdapter.downloads.search(
				query,
				limit,
				youtubeMusic,
				cookies,
				keyring,
				handle,
			);
		}
		return handle
			? Downloads.search(
					query,
					limit,
					youtubeMusic,
					cookies,
					keyring,
					asNativeJobHandle(handle),
				)
			: Downloads.search(query, limit, youtubeMusic, cookies, keyring);
	},

	fetchTrack(
		url: string,
		cookies: CookieBrowser,
		keyring: CookieKeyring,
		handle: JobHandleLike,
		onProgress: (event: ProgressEvent) => void,
	): Promise<CachedTrack> {
		if (testAdapter?.downloads?.fetchTrack) {
			return testAdapter.downloads.fetchTrack(
				url,
				cookies,
				keyring,
				handle,
				onProgress,
			);
		}
		return Downloads.fetchTrack(
			url,
			cookies,
			keyring,
			asNativeJobHandle(handle),
			(event) => onProgress(normalizeProgressEvent(event)),
		);
	},

	hasMediaUserToken(): Promise<boolean> {
		return testAdapter?.downloads?.hasMediaUserToken
			? testAdapter.downloads.hasMediaUserToken()
			: Downloads.hasMediaUserToken();
	},

	setMediaUserToken(token: string): Promise<void> {
		return testAdapter?.downloads?.setMediaUserToken
			? testAdapter.downloads.setMediaUserToken(token)
			: Downloads.setMediaUserToken(token);
	},

	clearMediaUserToken(): Promise<void> {
		return testAdapter?.downloads?.clearMediaUserToken
			? testAdapter.downloads.clearMediaUserToken()
			: Downloads.clearMediaUserToken();
	},

	searchAppleMusic(
		query: string,
		limit: number,
		handle?: JobHandleLike | null,
	): Promise<TrackInfo[]> {
		if (testAdapter?.downloads?.searchAppleMusic) {
			return testAdapter.downloads.searchAppleMusic(query, limit, handle);
		}
		return handle
			? Downloads.searchAppleMusic(query, limit, asNativeJobHandle(handle))
			: Downloads.searchAppleMusic(query, limit);
	},

	fetchAppleMusicTrack(
		url: string,
		wrapperLiteUrl: string,
		handle: JobHandleLike,
		onProgress: (event: ProgressEvent) => void,
	): Promise<CachedTrack> {
		if (testAdapter?.downloads?.fetchAppleMusicTrack) {
			return testAdapter.downloads.fetchAppleMusicTrack(
				url,
				wrapperLiteUrl,
				handle,
				onProgress,
			);
		}
		return Downloads.fetchAppleMusicTrack(
			url,
			wrapperLiteUrl,
			asNativeJobHandle(handle),
			(event) => onProgress(normalizeProgressEvent(event)),
		);
	},
};

/** Whether the live native DSP bridge is loaded. */
export function isNativeDspAvailable(): boolean {
	return true;
}
