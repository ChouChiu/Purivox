/** Shared domain types matching the `purivox-native` Rust FFI contract. */

export type OutputTracks = "vocal" | "backing" | "both";

export type ClipKind = "song" | "fragment" | "unmatched";

export type CookieBrowser =
	| "none"
	| "brave"
	| "chrome"
	| "chromium"
	| "edge"
	| "firefox"
	| "opera"
	| "safari"
	| "vivaldi"
	| "whale";

export type CookieKeyring =
	"auto" | "gnomeKeyring" | "kwallet6" | "kwallet5" | "kwallet" | "basicText";

export type TrackSlot = "stage" | "vocal" | "backing";

export type DownloadSource = "youtube" | "ytmusic" | "appleMusic";

export const SIGMA_AUTO = 0 as const;
export const SIGMA_CHOICES = [SIGMA_AUTO, 1, 3, 8, 16] as const;
export type SigmaChoice = (typeof SIGMA_CHOICES)[number];

export const STRENGTH_RANGE = {
	min: 0,
	max: 100,
	default: 100,
} as const;

export const COOKIE_BROWSERS: readonly CookieBrowser[] = [
	"none",
	"chrome",
	"chromium",
	"edge",
	"firefox",
	"brave",
	"safari",
	"opera",
	"vivaldi",
	"whale",
];

export const COOKIE_KEYRINGS: readonly CookieKeyring[] = [
	"auto",
	"gnomeKeyring",
	"kwallet6",
	"kwallet5",
	"kwallet",
	"basicText",
];

export const AUDIO_EXTENSIONS: readonly string[] = [
	"wav",
	"flac",
	"mp3",
	"m4a",
	"aac",
	"ogg",
	"opus",
	"aiff",
	"aif",
	"webm",
	"mkv",
	"mp4",
	"mov",
];

export interface AudioProbe {
	supported: boolean;
	path: string;
	sampleRate: number;
	channels: number;
	frames: number;
	durationSeconds: number;
	bitDepth: number;
	format: string;
	fileSize: number;
	error?: string | null;
}

export interface AudioStats {
	path: string;
	durationSeconds: number;
	sampleRate: number;
	channels: number;
	bitDepth: number;
	peakDbfs?: number | null;
	rmsDbfs?: number | null;
	fileSize: number;
}

export interface WaveformPeaks {
	buckets: number;
	durationSeconds: number;
	mins: number[];
	maxs: number[];
	rms?: number[];
}

export interface TimelineClip {
	kind: ClipKind;
	stageStart: number;
	stageEnd: number;
	source?: string | null;
	sourceIndex?: number | null;
	sourceStart: number;
	sourceEnd: number;
	confidence: number;
	enabled: boolean;
	manual: boolean;
	speed: number;
}

export interface StageAnalysis {
	durationSeconds: number;
	clips: TimelineClip[];
	missingSources: string[];
}

export interface IsolationRequest {
	stage: string;
	sources: string[];
	output: string;
	backingOutputPath?: string | null;
	strength: number;
	sigma: number;
	autoAlign: boolean;
	tracks: OutputTracks;
	stack: boolean;
	analysis?: StageAnalysis | null;
}

/** Alias used by UI stores and job builders. */
export type IsolationJobParams = IsolationRequest;

export interface IsolationResult {
	analysis: StageAnalysis;
	outputs: string[];
	audioStats: AudioStats[];
	stageRmsDbfs?: number | null;
	outputWaveforms?: WaveformPeaks[];
	elapsedMs: number;
}

export interface ProgressEvent {
	value: number;
	key: string;
	values: Record<string, string>;
}

export interface TrackInfo {
	url: string;
	identifier: string;
	title: string;
	uploader: string;
	credit: string;
	duration: number;
	artists: string[];
}

export interface CachedTrack {
	track: TrackInfo;
	path: string;
	size: number;
	downloaded: string;
}

export interface PlaybackState {
	loaded: boolean;
	playing: boolean;
	activeTrack: TrackSlot;
	availableTracks: TrackSlot[];
	positionSeconds: number;
	durationSeconds: number;
	volume: number;
	muted: boolean;
	loopStartSeconds?: number | null;
	loopEndSeconds?: number | null;
	levelLeft?: number;
	levelRight?: number;
}

export interface DownloadToolsStatus {
	ytDlp: boolean;
	ffmpeg: boolean;
}

export interface JobHandleLike {
	cancel(): void;
	readonly cancelled: boolean;
	dispose(): void;
}

export interface AudioPlayerLike {
	loadTracks(
		stage?: string | null,
		vocal?: string | null,
		backing?: string | null,
	): Promise<PlaybackState>;
	setActiveTrack(track: TrackSlot): void;
	play(): void;
	pause(): void;
	toggle(): void;
	seek(seconds: number): void;
	setVolume(volume: number): void;
	setMuted(muted: boolean): void;
	setLoopRange?(start?: number | null, end?: number | null): void;
	unload?(): void;
	state?(): PlaybackState;
	onStateChange(listener: (state: PlaybackState) => void): () => void;
	dispose(): void;
}

export interface WorkerBlockRequest {
	id: number;
	payload: Uint8Array;
}

export interface PurivoxApi {
	version(): string;
	setLogLevel?(level: string): void;
	pickFiles?(
		title: string | null,
		multiple: boolean,
		filterName: string | null,
		extensions: string[],
	): Promise<string[]>;
	pickFolder?(title: string | null): Promise<string | null>;
	pickSavePath?(
		title: string | null,
		defaultName: string | null,
		filterName: string | null,
		extensions: string[],
	): Promise<string | null>;
	revealPath?(path: string): Promise<void>;
	registerVirtualFile?(path: string, bytes: Uint8Array): void;
	readVirtualFile?(path: string): Uint8Array;
	virtualFileSize?(path: string): number | null;
	readVirtualFileChunk?(
		path: string,
		offset: number,
		length: number,
	): Uint8Array;
	removeVirtualFile?(path: string): boolean;
	setWebWorkerPool?(
		concurrency: number,
		onDispatch: (request: WorkerBlockRequest) => void,
	): void;
	clearWebWorkerPool?(): void;
	completeWebWorkerBlock?(id: number, result: Uint8Array): void;
	failWebWorkerBlock?(id: number, error: string): void;
	validateJob(req: IsolationRequest): string | null;
	plannedOutputs(output: string, tracks: OutputTracks): string[];
	defaultOutputPath(stage: string, tracks: OutputTracks): string;
	probeAudio(path: string): Promise<AudioProbe>;
	computeWaveform(
		path: string,
		buckets: number,
		handle?: JobHandleLike | null,
	): Promise<WaveformPeaks>;
	analyzeStage(
		req: IsolationRequest,
		handle: JobHandleLike,
		onProgress: (event: ProgressEvent) => void,
	): Promise<StageAnalysis>;
	runIsolation(
		req: IsolationRequest,
		handle: JobHandleLike,
		onProgress: (event: ProgressEvent) => void,
	): Promise<IsolationResult>;
	addManualClip(analysis: StageAnalysis, clip: TimelineClip): StageAnalysis;
	removeManualClip(analysis: StageAnalysis, index: number): StageAnalysis;
	editClip(
		analysis: StageAnalysis,
		index: number,
		enabled?: boolean | null,
		stageStart?: number | null,
		stageEnd?: number | null,
		sourceStart?: number | null,
		sourceEnd?: number | null,
	): StageAnalysis;
}

export interface DownloadsApi {
	looksLikeUrl(text: string): boolean;
	toolsAvailable(): Promise<DownloadToolsStatus>;
	listCache(): Promise<CachedTrack[]>;
	findCached(url: string): Promise<CachedTrack | null>;
	forgetCached(path: string, deleteFile: boolean): Promise<void>;
	search(
		query: string,
		limit: number,
		youtubeMusic: boolean,
		cookies: CookieBrowser,
		keyring: CookieKeyring,
		handle?: JobHandleLike | null,
	): Promise<TrackInfo[]>;
	fetchTrack(
		url: string,
		cookies: CookieBrowser,
		keyring: CookieKeyring,
		handle: JobHandleLike,
		onProgress: (event: ProgressEvent) => void,
	): Promise<CachedTrack>;
	hasMediaUserToken(): Promise<boolean>;
	setMediaUserToken(token: string): Promise<void>;
	clearMediaUserToken(): Promise<void>;
	searchAppleMusic(
		query: string,
		limit: number,
		handle?: JobHandleLike | null,
	): Promise<TrackInfo[]>;
	fetchAppleMusicTrack(
		url: string,
		wrapperLiteUrl: string,
		handle: JobHandleLike,
		onProgress: (event: ProgressEvent) => void,
	): Promise<CachedTrack>;
}
