import { batch, computed, platform, signal } from "nsh";
import {
	createJobHandle,
	purivoxNative,
} from "../../../shared/audio/nativeClient";
import {
	type IsolationRequest,
	type IsolationResult,
	type JobHandleLike,
	SIGMA_AUTO,
	type StageAnalysis,
	type WaveformPeaks,
} from "../../../shared/audio/types";
import { releaseWebVirtualFile } from "../../../shared/audio/webBridge";
import { ensureWebWorkerPoolReady } from "../../../shared/audio/webWorkerPool";
import { basename } from "../../../shared/format";
import { t, translateKey } from "../../../shared/i18n";
import { toast } from "../../../ui";
import {
	align,
	backingPath,
	backingPathUserEdited,
	outputPath,
	setOnStageChanged,
	sourcePaths,
	stagePath,
	stageProbe,
	strength,
	tracks,
} from "./inputsStore";
import { loadPreviewTracks } from "./previewStore";
import {
	analysis,
	clearTimelineFeedback,
	setAnalysisResult,
	timelineError,
	timelinePhaseKey,
} from "./timelineStore";

export type StudioJobKind = "analyze" | "isolate" | null;

const CLOCK_TICK_MS = 100;

const _busy = signal<boolean>(false);
const _cancelling = signal<boolean>(false);
const _jobKind = signal<StudioJobKind>(null);
const _progress = signal<number>(0);
const _phaseKey = signal<string>("");
const _phaseVars = signal<Record<string, string>>({});
const _elapsedSeconds = signal<number>(0);
const _lastResult = signal<IsolationResult | null>(null);
const _vocalWaveform = signal<WaveformPeaks | null>(null);
const _backingWaveform = signal<WaveformPeaks | null>(null);
const _errorMessage = signal<string | null>(null);

let activeHandle: JobHandleLike | null = null;
let elapsedTimer: ReturnType<typeof setInterval> | null = null;
let jobStartedAt = 0;
let jobSeq = 0;
let sessionRecorder: ((stage: string, sources: string[]) => void) | null = null;

function releasePreviousWebOutputs(outputs: readonly string[]): void {
	if (platform.os !== "web" || outputs.length === 0) return;
	const inUse = new Set<string>();
	const stage = stagePath().trim();
	if (stage) inUse.add(stage);
	for (const src of sourcePaths()) {
		const s = src.trim();
		if (s) inUse.add(s);
	}
	for (const out of outputs) {
		const trimmed = out.trim();
		if (trimmed && !inUse.has(trimmed)) {
			releaseWebVirtualFile(trimmed);
		}
	}
}

setOnStageChanged(() => {
	releasePreviousWebOutputs(_lastResult()?.outputs ?? []);
	batch(() => {
		_lastResult.set(null);
		_vocalWaveform.set(null);
		_backingWaveform.set(null);
		_errorMessage.set(null);
	});
});

export function setSessionRecorder(
	recorder: ((stage: string, sources: string[]) => void) | null,
): void {
	sessionRecorder = recorder;
}

function stopElapsedTimer(): void {
	if (elapsedTimer !== null) {
		clearInterval(elapsedTimer);
		elapsedTimer = null;
	}
}

function startElapsedTimer(): void {
	stopElapsedTimer();
	jobStartedAt = Date.now();
	_elapsedSeconds.set(0);
	elapsedTimer = setInterval(() => {
		_elapsedSeconds.set((Date.now() - jobStartedAt) / 1000);
	}, CLOCK_TICK_MS);
}

function buildRequest(): IsolationRequest {
	const customBacking =
		tracks() === "both" && backingPathUserEdited() && backingPath().trim()
			? backingPath().trim()
			: null;
	return {
		stage: stagePath().trim(),
		sources: sourcePaths(),
		output: outputPath().trim(),
		backingOutputPath: customBacking,
		strength: strength(),
		sigma: SIGMA_AUTO,
		autoAlign: align(),
		tracks: tracks(),
		stack: true,
		analysis: analysis(),
	};
}

function formatError(err: unknown): string {
	return err instanceof Error ? err.message : String(err);
}

export const busy = (): boolean => _busy();
export const isJobBusy = (): boolean => _busy();
export const cancelling = (): boolean => _cancelling();
export const jobKind = (): StudioJobKind => _jobKind();
export const progress = (): number => _progress();
export const phaseKey = (): string => _phaseKey() || timelinePhaseKey();
export const phaseVars = (): Record<string, string> => _phaseVars();
export const elapsedSeconds = (): number => _elapsedSeconds();
export const lastResult = (): IsolationResult | null => _lastResult();
export const vocalWaveform = (): WaveformPeaks | null => _vocalWaveform();
export const backingWaveform = (): WaveformPeaks | null => _backingWaveform();
export const errorMessage = (): string | null =>
	_errorMessage() ?? timelineError();

export function dismissError(): void {
	_errorMessage.set(null);
	clearTimelineFeedback();
}

export function dismissResult(): void {
	_lastResult.set(null);
}

export const validationErrorKey = computed<string | null>(() => {
	const stage = stagePath().trim();
	const sources = sourcePaths();
	if (!stage || sources.length === 0) return null;
	return purivoxNative.validateJob(buildRequest());
});

export const canAnalyze = computed<boolean>(
	() => !_busy() && stagePath().trim().length > 0 && sourcePaths().length > 0,
);

export const canIsolate = computed<boolean>(() => {
	if (_busy()) return false;
	const stage = stagePath().trim();
	const sources = sourcePaths();
	const out = outputPath().trim();
	if (!stage || sources.length === 0 || !out) return false;
	return purivoxNative.validateJob(buildRequest()) === null;
});

export const phaseText = computed<string>(() => {
	const key = _phaseKey() || timelinePhaseKey();
	if (!key) return "";
	return translateKey(key, _phaseKey() ? _phaseVars() : {});
});

export const plannedOutputs = computed<string[]>(() => {
	const out = outputPath().trim();
	if (!out) return [];
	return purivoxNative.plannedOutputs(out, tracks());
});

export async function runAnalyze(): Promise<StageAnalysis | null> {
	if (_busy()) return null;
	if (!stagePath().trim()) {
		_errorMessage.set(t("warn_no_stage"));
		return null;
	}
	if (sourcePaths().length === 0) {
		_errorMessage.set(t("warn_no_source"));
		return null;
	}

	sessionRecorder?.(stagePath().trim(), sourcePaths());

	const seq = ++jobSeq;
	const handle = createJobHandle();
	activeHandle = handle;
	clearTimelineFeedback();

	batch(() => {
		_busy.set(true);
		_cancelling.set(false);
		_jobKind.set("analyze");
		_progress.set(0);
		_phaseKey.set("stage_loading");
		_phaseVars.set({});
		_errorMessage.set(null);
	});
	startElapsedTimer();

	try {
		const req: IsolationRequest = {
			...buildRequest(),
			output:
				outputPath().trim() ||
				purivoxNative.defaultOutputPath(stagePath().trim(), tracks()),
			analysis: null,
		};
		const result = await purivoxNative.analyzeStage(req, handle, (event) => {
			if (seq !== jobSeq) return;
			batch(() => {
				_progress.set(Math.max(0, Math.min(100, event.value)));
				_phaseKey.set(event.key);
				_phaseVars.set(event.values ?? {});
				_elapsedSeconds.set((Date.now() - jobStartedAt) / 1000);
			});
		});

		if (seq !== jobSeq) return null;
		const songCount = result.clips.filter((c) => c.kind === "song").length;
		batch(() => {
			setAnalysisResult(result, true);
			_progress.set(100);
			_phaseKey.set("stage_analysis_done");
			_phaseVars.set({ count: String(songCount) });
		});
		return result;
	} catch (err) {
		if (seq !== jobSeq) return null;
		if (handle.cancelled) {
			batch(() => {
				_phaseKey.set("cancelled");
				_phaseVars.set({});
			});
			return null;
		}
		const msg = formatError(err);
		batch(() => {
			_errorMessage.set(t("err_status", { msg }));
			_phaseKey.set("");
			_phaseVars.set({});
		});
		toast.error(t("err_title"), msg);
		return null;
	} finally {
		if (activeHandle === handle) activeHandle = null;
		handle.dispose();
		if (seq === jobSeq) {
			stopElapsedTimer();
			_elapsedSeconds.set((Date.now() - jobStartedAt) / 1000);
			batch(() => {
				_busy.set(false);
				_cancelling.set(false);
				_jobKind.set(null);
			});
		}
	}
}

export async function runIsolate(): Promise<IsolationResult | null> {
	if (_busy()) return null;
	const req = buildRequest();
	const validationKey = purivoxNative.validateJob(req);
	if (validationKey) {
		const msg = translateKey(validationKey);
		_errorMessage.set(msg);
		toast.warning(t("warn_title"), msg);
		return null;
	}

	sessionRecorder?.(req.stage, req.sources);
	releasePreviousWebOutputs(_lastResult()?.outputs ?? []);

	const seq = ++jobSeq;
	const handle = createJobHandle();
	activeHandle = handle;
	clearTimelineFeedback();

	batch(() => {
		_busy.set(true);
		_cancelling.set(false);
		_jobKind.set("isolate");
		_progress.set(0);
		_phaseKey.set("loading_stage");
		_phaseVars.set({});
		_errorMessage.set(null);
		_vocalWaveform.set(null);
		_backingWaveform.set(null);
	});
	startElapsedTimer();

	try {
		if (platform.os === "web") {
			await ensureWebWorkerPoolReady();
		}
		const result = await purivoxNative.runIsolation(req, handle, (event) => {
			if (seq !== jobSeq) return;
			batch(() => {
				_progress.set(Math.max(0, Math.min(100, event.value)));
				_phaseKey.set(event.key);
				_phaseVars.set(event.values ?? {});
				_elapsedSeconds.set((Date.now() - jobStartedAt) / 1000);
			});
		});

		if (seq !== jobSeq) return null;
		const primaryOutput = result.outputs[0] ?? req.output;
		const wf = result.outputWaveforms ?? [];
		const nextVocalWf = req.tracks === "backing" ? null : (wf[0] ?? null);
		const nextBackingWf =
			req.tracks === "backing"
				? (wf[0] ?? null)
				: req.tracks === "both"
					? (wf[1] ?? null)
					: null;
		batch(() => {
			_lastResult.set(result);
			_vocalWaveform.set(nextVocalWf);
			_backingWaveform.set(nextBackingWf);
			setAnalysisResult(result.analysis, false);
			_progress.set(100);
			_phaseKey.set("done_status");
			_phaseVars.set({ path: primaryOutput });
		});

		let vocalOut: string | null = null;
		let backingOut: string | null = null;
		if (req.tracks === "vocal") {
			vocalOut = result.outputs[0] ?? null;
		} else if (req.tracks === "backing") {
			backingOut = result.outputs[0] ?? null;
		} else {
			vocalOut = result.outputs[0] ?? null;
			backingOut = result.outputs[1] ?? null;
		}
		const fallbackDuration =
			result.audioStats[0]?.durationSeconds ?? stageProbe()?.durationSeconds;
		await loadPreviewTracks(req.stage, vocalOut, backingOut, fallbackDuration);

		toast.success(t("done_title"), basename(primaryOutput));
		return result;
	} catch (err) {
		if (seq !== jobSeq) return null;
		if (handle.cancelled) {
			batch(() => {
				_phaseKey.set("cancelled");
				_phaseVars.set({});
			});
			return null;
		}
		const msg = formatError(err);
		batch(() => {
			_errorMessage.set(t("err_status", { msg }));
			_phaseKey.set("");
			_phaseVars.set({});
		});
		toast.error(t("err_title"), msg);
		return null;
	} finally {
		if (activeHandle === handle) activeHandle = null;
		handle.dispose();
		if (seq === jobSeq) {
			stopElapsedTimer();
			_elapsedSeconds.set((Date.now() - jobStartedAt) / 1000);
			batch(() => {
				_busy.set(false);
				_cancelling.set(false);
				_jobKind.set(null);
			});
		}
	}
}

export function cancelJob(): void {
	if (!activeHandle || !_busy()) return;
	_cancelling.set(true);
	_phaseKey.set("cancelling");
	_phaseVars.set({});
	activeHandle.cancel();
}

export function resetJobStore(): void {
	if (activeHandle) {
		activeHandle.cancel();
		activeHandle.dispose();
		activeHandle = null;
	}
	stopElapsedTimer();
	jobSeq += 1;
	releasePreviousWebOutputs(_lastResult()?.outputs ?? []);
	batch(() => {
		_busy.set(false);
		_cancelling.set(false);
		_jobKind.set(null);
		_progress.set(0);
		_phaseKey.set("");
		_phaseVars.set({});
		_elapsedSeconds.set(0);
		_lastResult.set(null);
		_vocalWaveform.set(null);
		_backingWaveform.set(null);
		_errorMessage.set(null);
	});
}
