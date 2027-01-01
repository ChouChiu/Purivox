// biome-ignore lint/style/useNodejsImportProtocol: NSH standard modules require bare "fs/promises" without the node: prefix
import { type Dirent, readdir, stat } from "fs/promises";
import { batch, openUrl, Picker, platform, signal } from "nsh";
import {
	createJobHandle,
	purivoxNative,
} from "../../../shared/audio/nativeClient";
import {
	AUDIO_EXTENSIONS,
	type AudioProbe,
	type JobHandleLike,
	type OutputTracks,
	STRENGTH_RANGE,
	type WaveformPeaks,
} from "../../../shared/audio/types";
import {
	computeWaveformFromCachedWebBuffer,
	downloadWebVirtualFile,
	registerPickedWebFile,
	releaseWebVirtualFile,
} from "../../../shared/audio/webBridge";
import { t } from "../../../shared/i18n";
import { toast } from "../../../ui";
import { loadPreviewTracks, setFallbackDuration } from "./previewStore";
import { invalidateAnalysis } from "./timelineStore";

export type FetchTarget = "stage" | "source";

const WAVEFORM_BUCKETS = 600;
const PROBE_CONCURRENCY = 4;
const AUDIO_EXT_SET = new Set(AUDIO_EXTENSIONS.map((e) => e.toLowerCase()));

const _stagePath = signal<string>("");
const _stageProbe = signal<AudioProbe | null>(null);
const _stageWaveform = signal<WaveformPeaks | null>(null);
const _sourcePaths = signal<string[]>([]);
const _sourceProbes = signal<Record<string, AudioProbe>>({});
const _selectedSourcePath = signal<string | null>(null);

const _strength = signal<number>(STRENGTH_RANGE.default);
const _align = signal<boolean>(true);
const _tracks = signal<OutputTracks>("both");
const _outputPath = signal<string>("");
const _backingPath = signal<string>("");
const _outputPathUserEdited = signal<boolean>(false);
const _backingPathUserEdited = signal<boolean>(false);

let stageLoadSeq = 0;
let activeWaveformHandle: JobHandleLike | null = null;
let onStageChangedCallback: (() => void) | null = null;

export function setOnStageChanged(cb: (() => void) | null): void {
	onStageChangedCallback = cb;
}

export function normalizePath(path: string): string {
	const trimmed = path.trim();
	if (trimmed.startsWith("file://")) {
		try {
			return decodeURIComponent(trimmed.replace(/^file:\/\//, ""));
		} catch {
			return trimmed.replace(/^file:\/\//, "");
		}
	}
	return trimmed;
}

export function parentDirectory(filePath: string): string {
	const normalized = normalizePath(filePath);
	const slash = Math.max(
		normalized.lastIndexOf("/"),
		normalized.lastIndexOf("\\"),
	);
	return slash > 0 ? normalized.slice(0, slash) : normalized;
}

function joinPath(dir: string, name: string): string {
	if (dir.endsWith("/") || dir.endsWith("\\")) return `${dir}${name}`;
	const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
	return `${dir}${sep}${name}`;
}

export function isSupportedAudioPath(filePath: string): boolean {
	const dot = filePath.lastIndexOf(".");
	if (dot < 0) return false;
	const ext = filePath.slice(dot + 1).toLowerCase();
	return AUDIO_EXT_SET.has(ext);
}

function syncDerivedOutputPaths(): void {
	const out = _outputPath();
	const currentTracks = _tracks();
	if (!out.trim()) {
		if (!_backingPathUserEdited()) {
			_backingPath.set("");
		}
		return;
	}
	const planned = purivoxNative.plannedOutputs(out, currentTracks);
	if (currentTracks === "backing") {
		_backingPath.set(planned[0] ?? out);
	} else if (currentTracks === "both") {
		if (!_backingPathUserEdited()) {
			_backingPath.set(planned[1] ?? "");
		}
	} else if (!_backingPathUserEdited()) {
		_backingPath.set("");
	}
}

function cancelActiveWaveform(): void {
	if (activeWaveformHandle) {
		try {
			activeWaveformHandle.cancel();
			activeWaveformHandle.dispose();
		} catch {
			// Ignore if handle already disposed.
		}
		activeWaveformHandle = null;
	}
}

export async function scanAudioDirectory(
	dirPath: string,
	maxDepth = 6,
): Promise<string[]> {
	const results: string[] = [];
	const visit = async (currentDir: string, depth: number): Promise<void> => {
		if (depth > maxDepth) return;
		let entries: Dirent[];
		try {
			entries = await readdir(currentDir, { withFileTypes: true });
		} catch {
			return;
		}
		for (const entry of entries) {
			if (entry.name.startsWith(".")) continue;
			const full = joinPath(currentDir, entry.name);
			if (entry.isDirectory()) {
				await visit(full, depth + 1);
			} else if (isSupportedAudioPath(full)) {
				results.push(full);
			}
		}
	};
	await visit(normalizePath(dirPath), 0);
	return results;
}

async function expandDroppedPaths(rawPaths: string[]): Promise<string[]> {
	const expanded: string[] = [];
	for (const raw of rawPaths) {
		const path = normalizePath(raw);
		if (!path) continue;
		try {
			const info = await stat(path);
			if (info.isDirectory()) {
				const scanned = await scanAudioDirectory(path);
				expanded.push(...scanned);
				continue;
			}
		} catch {
			// In headless tests or virtual paths where stat fails, treat as file path.
		}
		expanded.push(path);
	}
	return expanded;
}

function releaseUnusedWebVirtualFiles(candidates: readonly string[]): void {
	if (platform.os !== "web") return;
	const inUse = new Set<string>();
	const currentStage = _stagePath().trim();
	if (currentStage) inUse.add(currentStage);
	for (const src of _sourcePaths()) {
		if (src.trim()) inUse.add(src);
	}
	for (const candidate of candidates) {
		const normalized = candidate.trim();
		if (normalized && !inUse.has(normalized)) {
			releaseWebVirtualFile(normalized);
		}
	}
}

function extractPickedPath(entry: {
	name: string;
	file?: File | null;
}): string {
	const fileWithPath = entry.file as (File & { path?: string }) | null;
	if (fileWithPath && typeof fileWithPath.path === "string") {
		return fileWithPath.path;
	}
	return entry.name;
}

// Reactive getters
export const stagePath = (): string => _stagePath();
export const stageProbe = (): AudioProbe | null => _stageProbe();
export const stageWaveform = (): WaveformPeaks | null => _stageWaveform();
export const sourcePaths = (): string[] => _sourcePaths();
export const sourceProbes = (): Record<string, AudioProbe> => _sourceProbes();
export const selectedSourcePath = (): string | null => _selectedSourcePath();

export const strength = (): number => _strength();
export const align = (): boolean => _align();
export const tracks = (): OutputTracks => _tracks();
export const outputPath = (): string => _outputPath();
export const backingPath = (): string => _backingPath();
export const backingPathUserEdited = (): boolean => _backingPathUserEdited();

// Parameter mutators
export function setStrength(value: number): void {
	const clamped = Math.max(
		STRENGTH_RANGE.min,
		Math.min(STRENGTH_RANGE.max, Math.round(value)),
	);
	_strength.set(clamped);
}

export function setAlign(enabled: boolean): void {
	_align.set(enabled);
}

export function setTracks(next: OutputTracks): void {
	batch(() => {
		_tracks.set(next);
		if (!_outputPathUserEdited() && _stagePath().trim()) {
			_outputPath.set(
				purivoxNative.defaultOutputPath(_stagePath().trim(), next),
			);
		}
		syncDerivedOutputPaths();
	});
}

export function setOutputPath(path: string, userEdited = true): void {
	batch(() => {
		_outputPath.set(path);
		_outputPathUserEdited.set(userEdited && path.trim().length > 0);
		syncDerivedOutputPaths();
	});
}

export function setBackingPath(path: string, userEdited = true): void {
	batch(() => {
		_backingPath.set(path);
		_backingPathUserEdited.set(userEdited && path.trim().length > 0);
	});
}

export function resetOutputPathToDefault(): void {
	const stage = _stagePath().trim();
	batch(() => {
		_outputPathUserEdited.set(false);
		_outputPath.set(
			stage ? purivoxNative.defaultOutputPath(stage, _tracks()) : "",
		);
		syncDerivedOutputPaths();
	});
}

export function resetBackingPathToDefault(): void {
	batch(() => {
		_backingPathUserEdited.set(false);
		syncDerivedOutputPaths();
	});
}

export function setSelectedSourcePath(path: string | null): void {
	_selectedSourcePath.set(path);
}

// File loading & pickers
export async function setStageFile(rawPath: string): Promise<void> {
	const path = normalizePath(rawPath);
	if (!path) return;
	const previousStage = _stagePath().trim();
	const seq = ++stageLoadSeq;
	cancelActiveWaveform();

	batch(() => {
		_stagePath.set(path);
		_stageProbe.set(null);
		_stageWaveform.set(null);
		invalidateAnalysis();
		if (!_outputPathUserEdited()) {
			_outputPath.set(purivoxNative.defaultOutputPath(path, _tracks()));
		}
		syncDerivedOutputPaths();
	});
	if (previousStage && previousStage !== path) {
		releaseUnusedWebVirtualFiles([previousStage]);
	}
	onStageChangedCallback?.();

	void loadPreviewTracks(path, null, null);

	try {
		const probe = await purivoxNative.probeAudio(path);
		if (seq !== stageLoadSeq) return;
		_stageProbe.set(probe);
		if (probe.durationSeconds > 0) {
			setFallbackDuration(probe.durationSeconds);
		}
	} catch {
		// Native probe unavailable or unsupported file; UI still shows filename.
	}

	if (platform.os === "web") {
		const cachedPeaks = computeWaveformFromCachedWebBuffer(
			path,
			WAVEFORM_BUCKETS,
		);
		if (cachedPeaks) {
			_stageWaveform.set(cachedPeaks);
			return;
		}
	}

	const waveHandle = createJobHandle();
	activeWaveformHandle = waveHandle;
	try {
		const peaks = await purivoxNative.computeWaveform(
			path,
			WAVEFORM_BUCKETS,
			waveHandle,
		);
		if (seq !== stageLoadSeq) return;
		_stageWaveform.set(peaks);
	} catch (err) {
		if (seq === stageLoadSeq) {
			console.warn("[purivox] computeWaveform failed:", err);
		}
	} finally {
		if (activeWaveformHandle === waveHandle) {
			activeWaveformHandle = null;
		}
		try {
			waveHandle.dispose();
		} catch {
			// Ignore if already disposed.
		}
	}
}

export function clearStageFile(): void {
	const previousStage = _stagePath().trim();
	stageLoadSeq += 1;
	cancelActiveWaveform();
	batch(() => {
		_stagePath.set("");
		_stageProbe.set(null);
		_stageWaveform.set(null);
		invalidateAnalysis();
		if (!_outputPathUserEdited()) {
			_outputPath.set("");
			if (!_backingPathUserEdited()) {
				_backingPath.set("");
			}
		}
	});
	if (previousStage) {
		releaseUnusedWebVirtualFiles([previousStage]);
	}
	onStageChangedCallback?.();
	void loadPreviewTracks(null, null, null);
}

export async function addSourceFiles(rawPaths: string[]): Promise<void> {
	const cleaned = rawPaths.map(normalizePath).filter((p) => p.length > 0);
	if (cleaned.length === 0) return;

	const existing = new Set(_sourcePaths());
	const added: string[] = [];
	let skippedDuplicate = false;

	for (const path of cleaned) {
		if (existing.has(path)) {
			skippedDuplicate = true;
			continue;
		}
		existing.add(path);
		added.push(path);
	}

	if (skippedDuplicate && added.length === 0) {
		toast.warning(t("source_already_added"));
		return;
	}

	if (added.length > 0) {
		batch(() => {
			_sourcePaths.update((list) => [...list, ...added]);
			if (!_selectedSourcePath()) {
				_selectedSourcePath.set(added[0]);
			}
			invalidateAnalysis();
		});

		let cursor = 0;
		const workerCount =
			platform.os === "web" ? 1 : Math.min(PROBE_CONCURRENCY, added.length);
		const runProbeWorker = async () => {
			while (cursor < added.length) {
				const path = added[cursor++];
				if (!path || !_sourcePaths().includes(path)) continue;
				try {
					const probe = await purivoxNative.probeAudio(path);
					if (!_sourcePaths().includes(path)) continue;
					_sourceProbes.update((map) => ({ ...map, [path]: probe }));
				} catch {
					// Probe failure does not prevent keeping the path in the list.
				}
			}
		};
		for (let i = 0; i < workerCount; i++) {
			void runProbeWorker();
		}
	}
}

export function removeSourceFile(path: string): void {
	batch(() => {
		_sourcePaths.update((list) => list.filter((p) => p !== path));
		_sourceProbes.update((map) => {
			const next = { ...map };
			delete next[path];
			return next;
		});
		if (_selectedSourcePath() === path) {
			_selectedSourcePath.set(_sourcePaths()[0] ?? null);
		}
		invalidateAnalysis();
	});
	releaseUnusedWebVirtualFiles([path]);
}

export function clearSources(): void {
	const removed = [..._sourcePaths()];
	batch(() => {
		_sourcePaths.set([]);
		_sourceProbes.set({});
		_selectedSourcePath.set(null);
		invalidateAnalysis();
	});
	releaseUnusedWebVirtualFiles(removed);
}

export async function pickStageFile(): Promise<string | null> {
	try {
		if (platform.os !== "web" && purivoxNative.pickFiles) {
			const paths = await purivoxNative.pickFiles(
				t("file_select"),
				false,
				t("file_select"),
				[...AUDIO_EXTENSIONS],
			);
			const first = paths[0];
			if (!first) return null;
			await setStageFile(first);
			return first;
		}
		const picked = await Picker.pickFiles({
			multiple: false,
			filters: [
				{
					name: t("file_select"),
					extensions: [...AUDIO_EXTENSIONS],
				},
			],
		});
		const firstEntry = picked[0];
		if (!firstEntry) return null;
		const resolved =
			platform.os === "web"
				? await registerPickedWebFile(firstEntry, { cacheForPlayback: true })
				: extractPickedPath(firstEntry);
		if (!resolved) return null;
		await setStageFile(resolved);
		return resolved;
	} catch {
		return null;
	}
}

export async function pickSourceFiles(): Promise<string[]> {
	try {
		if (platform.os !== "web" && purivoxNative.pickFiles) {
			const rawPaths = await purivoxNative.pickFiles(
				t("sources_title"),
				true,
				t("sources_title"),
				[...AUDIO_EXTENSIONS],
			);
			const paths = rawPaths.filter((p) => p.length > 0);
			if (paths.length > 0) {
				await addSourceFiles(paths);
			}
			return paths;
		}
		const picked = await Picker.pickFiles({
			multiple: true,
			filters: [
				{
					name: t("sources_title"),
					extensions: [...AUDIO_EXTENSIONS],
				},
			],
		});
		const paths: string[] = [];
		for (const entry of picked) {
			const resolved =
				platform.os === "web"
					? await registerPickedWebFile(entry)
					: extractPickedPath(entry);
			if (resolved && resolved.length > 0) {
				paths.push(resolved);
			}
		}
		if (paths.length > 0) {
			await addSourceFiles(paths);
		}
		return paths;
	} catch {
		return [];
	}
}

export async function pickSourceFolder(): Promise<string[]> {
	try {
		if (platform.os !== "web" && purivoxNative.pickFolder) {
			const folder = await purivoxNative.pickFolder(t("stage_add_folder"));
			if (!folder) return [];
			const scanned = await scanAudioDirectory(folder);
			const unique = Array.from(new Set(scanned));
			if (unique.length === 0) {
				toast.info(t("stage_folder_empty"));
				return [];
			}
			await addSourceFiles(unique);
			toast.success(t("stage_folder_added", { count: unique.length }));
			return unique;
		}
		const picked = await Picker.pickFiles({
			multiple: true,
			filters: [
				{
					name: t("sources_title"),
					extensions: [...AUDIO_EXTENSIONS],
				},
			],
		});
		if (platform.os === "web") {
			const registered: string[] = [];
			for (const entry of picked) {
				const candidateName = entry.relativePath?.trim() || entry.name.trim();
				if (!isSupportedAudioPath(candidateName)) continue;
				const resolved = await registerPickedWebFile(entry);
				if (resolved) registered.push(resolved);
			}
			const unique = Array.from(new Set(registered));
			if (unique.length === 0) {
				toast.info(t("stage_folder_empty"));
				return [];
			}
			await addSourceFiles(unique);
			toast.success(t("stage_folder_added", { count: unique.length }));
			return unique;
		}
		const rawPaths = picked
			.map(extractPickedPath)
			.map(normalizePath)
			.filter((p) => p.length > 0);
		if (rawPaths.length === 0) return [];

		const collected: string[] = [];
		for (const p of rawPaths) {
			try {
				const info = await stat(p);
				if (info.isDirectory()) {
					const found = await scanAudioDirectory(p);
					collected.push(...found);
					continue;
				}
			} catch {
				// Fall through to parent directory scan when single file selected.
			}
			if (rawPaths.length === 1) {
				const dir = parentDirectory(p);
				const scanned = await scanAudioDirectory(dir);
				if (scanned.length > 0) {
					collected.push(...scanned);
					continue;
				}
			}
			if (isSupportedAudioPath(p)) {
				collected.push(p);
			}
		}

		const unique = Array.from(new Set(collected));
		if (unique.length === 0) {
			toast.info(t("stage_folder_empty"));
			return [];
		}
		await addSourceFiles(unique);
		toast.success(t("stage_folder_added", { count: unique.length }));
		return unique;
	} catch {
		return [];
	}
}

export async function pickOutputPath(): Promise<string | null> {
	try {
		const useNativeSave =
			platform.os !== "web" && Boolean(purivoxNative.pickSavePath);
		const pickedPath =
			useNativeSave && purivoxNative.pickSavePath
				? await purivoxNative.pickSavePath(
						t("output_file"),
						_outputPath().trim()
							? (_outputPath().split(/[\\/]/).pop() ?? "output_vocals.wav")
							: "output_vocals.wav",
						"WAV",
						["wav"],
					)
				: null;
		if (pickedPath) {
			const normalized = normalizePath(pickedPath);
			if (!normalized) return null;
			setOutputPath(normalized, true);
			return normalized;
		}
		if (useNativeSave) return null;

		const picked = await Picker.pickFiles({
			multiple: false,
			filters: [{ name: "WAV", extensions: ["wav"] }],
		});
		const first = picked[0];
		if (!first) return null;
		const path = normalizePath(extractPickedPath(first));
		if (!path) return null;
		setOutputPath(path, true);
		return path;
	} catch {
		return null;
	}
}

export async function pickBackingOutputPath(): Promise<string | null> {
	try {
		const fallbackName = _backingPath().trim()
			? (_backingPath().split(/[\\/]/).pop() ?? "output_backing.wav")
			: "output_backing.wav";
		const useNativeSave =
			platform.os !== "web" && Boolean(purivoxNative.pickSavePath);
		const pickedPath =
			useNativeSave && purivoxNative.pickSavePath
				? await purivoxNative.pickSavePath(
						t("track_backing"),
						fallbackName,
						"WAV",
						["wav"],
					)
				: null;
		if (pickedPath) {
			const normalized = normalizePath(pickedPath);
			if (!normalized) return null;
			setBackingPath(normalized, true);
			return normalized;
		}
		if (useNativeSave) return null;

		const picked = await Picker.pickFiles({
			multiple: false,
			filters: [{ name: "WAV", extensions: ["wav"] }],
		});
		const first = picked[0];
		if (!first) return null;
		const path = normalizePath(extractPickedPath(first));
		if (!path) return null;
		setBackingPath(path, true);
		return path;
	} catch {
		return null;
	}
}

export async function handleFileDropUris(
	uris: string[],
	target: FetchTarget,
): Promise<void> {
	const paths = await expandDroppedPaths(uris);
	if (paths.length === 0) return;
	if (target === "stage") {
		await setStageFile(paths[0]);
		if (paths.length > 1) {
			await addSourceFiles(paths.slice(1));
		}
		return;
	}
	await addSourceFiles(paths);
}

/**
 * Smart multi-file drop handler:
 * - If Stage is empty and 1 file is dropped, assigns it as Stage.
 * - If Stage is empty and multiple files are dropped, probes durations in parallel,
 *   assigns the longest file as Stage and the rest as Sources.
 * - If Stage is already loaded, adds all dropped files as Sources.
 */
export async function handleSmartFileDrop(
	rawUris: string[],
	onSwitchToStudio?: () => void,
): Promise<void> {
	const paths = await expandDroppedPaths(rawUris);
	if (paths.length === 0) return;

	onSwitchToStudio?.();

	if (_stagePath().trim().length > 0) {
		await addSourceFiles(paths);
		return;
	}

	if (paths.length === 1) {
		await setStageFile(paths[0]);
		return;
	}

	const probed = await Promise.all(
		paths.map(async (path) => {
			try {
				const probe = await purivoxNative.probeAudio(path);
				return { path, duration: probe.durationSeconds ?? 0 };
			} catch {
				return { path, duration: 0 };
			}
		}),
	);

	let longestIdx = 0;
	for (let i = 1; i < probed.length; i++) {
		if (probed[i].duration > probed[longestIdx].duration) {
			longestIdx = i;
		}
	}

	const stage = probed[longestIdx].path;
	const sources = probed
		.filter((_, i) => i !== longestIdx)
		.map((entry) => entry.path);

	await setStageFile(stage);
	if (sources.length > 0) {
		await addSourceFiles(sources);
	}
}

/** Restores a saved stage + sources session in one step. */
export async function loadSession(
	nextStagePath: string,
	nextSourcePaths: readonly string[],
): Promise<void> {
	clearSources();
	await setStageFile(nextStagePath);
	if (nextSourcePaths.length > 0) {
		await addSourceFiles([...nextSourcePaths]);
	}
}

export function revealInFolder(filePath: string): void {
	const normalized = normalizePath(filePath);
	if (!normalized) return;
	if (platform.os === "web") {
		downloadWebVirtualFile(normalized);
		return;
	}
	if (purivoxNative.revealPath) {
		void purivoxNative.revealPath(normalized).catch(() => {
			const dir = parentDirectory(normalized);
			if (!dir) return;
			void openUrl(dir.startsWith("file://") ? dir : `file://${dir}`).catch(
				() => {},
			);
		});
		return;
	}
	const dir = parentDirectory(normalized);
	if (!dir) return;
	const url = dir.startsWith("file://") ? dir : `file://${dir}`;
	openUrl(url).catch(() => {
		// Non-fatal if OS refuses file:// scheme.
	});
}

export function resetInputsStore(): void {
	const removed = [_stagePath().trim(), ..._sourcePaths()].filter(Boolean);
	stageLoadSeq += 1;
	cancelActiveWaveform();
	batch(() => {
		_stagePath.set("");
		_stageProbe.set(null);
		_stageWaveform.set(null);
		_sourcePaths.set([]);
		_sourceProbes.set({});
		_selectedSourcePath.set(null);
		_strength.set(STRENGTH_RANGE.default);
		_align.set(true);
		_tracks.set("both");
		_outputPath.set("");
		_backingPath.set("");
		_outputPathUserEdited.set(false);
		_backingPathUserEdited.set(false);
	});
	releaseUnusedWebVirtualFiles(removed);
}
