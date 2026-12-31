import { batch, Clipboard, computed, signal } from "nsh";
import { purivoxNative } from "../../../shared/audio/nativeClient";
import type { StageAnalysis, TimelineClip } from "../../../shared/audio/types";
import { formatRange } from "../../../shared/format";
import { t } from "../../../shared/i18n";
import { animateLayoutChange, toast } from "../../../ui";
import { playerLoaded, seekPreview, syncLoopRange } from "./previewStore";

export interface EditClipPatch {
	enabled?: boolean | null;
	stageStart?: number | null;
	stageEnd?: number | null;
	sourceStart?: number | null;
	sourceEnd?: number | null;
}

export interface AddManualClipInput {
	stageStart?: number;
	stageEnd?: number;
	source?: string;
	sourceStart?: number;
	sourceEnd?: number;
}

export interface ManualClipContext {
	sourcePaths: string[];
	selectedSourcePath: string | null;
	stageDurationSeconds?: number;
}

const MAX_HISTORY = 30;

const _analysis = signal<StageAnalysis | null>(null);
const _selectedClipIndex = signal<number | null>(null);
const _undoStack = signal<(StageAnalysis | null)[]>([]);
const _redoStack = signal<(StageAnalysis | null)[]>([]);
const _timelineError = signal<string | null>(null);
const _timelinePhaseKey = signal<string>("");

function cloneAnalysis(value: StageAnalysis | null): StageAnalysis | null {
	if (!value) return null;
	return {
		durationSeconds: value.durationSeconds,
		clips: value.clips.map((c) => ({ ...c })),
		missingSources: [...value.missingSources],
	};
}

function pushUndoSnapshot(snapshot: StageAnalysis | null): void {
	_undoStack.update((stack) => {
		const next = [...stack, cloneAnalysis(snapshot)];
		return next.length > MAX_HISTORY
			? next.slice(next.length - MAX_HISTORY)
			: next;
	});
	_redoStack.set([]);
}

function syncSelectedClipLoop(index: number | null): void {
	if (index === null) {
		syncLoopRange(null);
		return;
	}
	const clip = _analysis()?.clips[index];
	if (clip && clip.stageEnd > clip.stageStart) {
		syncLoopRange([clip.stageStart, clip.stageEnd]);
	} else {
		syncLoopRange(null);
	}
}

export const analysis = (): StageAnalysis | null => _analysis();
export const clips = computed<TimelineClip[]>(() => _analysis()?.clips ?? []);
export const missingSources = computed<string[]>(
	() => _analysis()?.missingSources ?? [],
);
export const selectedClipIndex = (): number | null => _selectedClipIndex();
export const selectedClip = computed<TimelineClip | null>(() => {
	const idx = _selectedClipIndex();
	if (idx === null) return null;
	return _analysis()?.clips[idx] ?? null;
});
export const canUndo = computed<boolean>(() => _undoStack().length > 0);
export const canRedo = computed<boolean>(() => _redoStack().length > 0);
export const timelineError = (): string | null => _timelineError();
export const timelinePhaseKey = (): string => _timelinePhaseKey();

export function clearTimelineFeedback(): void {
	batch(() => {
		_timelineError.set(null);
		_timelinePhaseKey.set("");
	});
}

export function setAnalysisResult(
	next: StageAnalysis | null,
	selectFirst = false,
): void {
	batch(() => {
		_analysis.set(next);
		_undoStack.set([]);
		_redoStack.set([]);
		_timelineError.set(null);
		const nextIdx = selectFirst && next && next.clips.length > 0 ? 0 : null;
		_selectedClipIndex.set(nextIdx);
	});
	syncSelectedClipLoop(_selectedClipIndex());
}

export function invalidateAnalysis(): void {
	batch(() => {
		_analysis.set(null);
		_selectedClipIndex.set(null);
		_undoStack.set([]);
		_redoStack.set([]);
		_timelineError.set(null);
	});
	syncLoopRange(null);
}

export function selectClip(index: number | null): void {
	_selectedClipIndex.set(index);
	syncSelectedClipLoop(index);
	if (index === null) return;
	const clip = _analysis()?.clips[index];
	if (clip && playerLoaded()) {
		seekPreview(clip.stageStart);
	}
}

export function toggleClip(index: number): void {
	const current = _analysis();
	if (!current) return;
	const target = current.clips[index];
	if (!target || target.kind === "unmatched") return;
	try {
		const updated = purivoxNative.editClip(current, index, !target.enabled);
		pushUndoSnapshot(current);
		batch(() => {
			_analysis.set(updated);
			_timelineError.set(null);
			_timelinePhaseKey.set("stage_manual_updated");
		});
	} catch (err) {
		_timelineError.set(err instanceof Error ? err.message : String(err));
	}
}

export function setAllClipsEnabled(enabled: boolean): void {
	const current = _analysis();
	if (!current) return;
	const hasChanges = current.clips.some(
		(clip) => clip.kind !== "unmatched" && clip.enabled !== enabled,
	);
	if (!hasChanges) return;
	pushUndoSnapshot(current);
	const nextClips = current.clips.map((clip) =>
		clip.kind === "unmatched" ? clip : { ...clip, enabled },
	);
	batch(() => {
		_analysis.set({
			...current,
			clips: nextClips,
		});
		_timelineError.set(null);
		_timelinePhaseKey.set("stage_manual_updated");
	});
}

export function soloClip(index: number): void {
	const current = _analysis();
	if (!current) return;
	const target = current.clips[index];
	if (!target || target.kind === "unmatched") return;
	pushUndoSnapshot(current);
	const nextClips = current.clips.map((clip, i) =>
		clip.kind === "unmatched" ? clip : { ...clip, enabled: i === index },
	);
	batch(() => {
		_analysis.set({
			...current,
			clips: nextClips,
		});
		_selectedClipIndex.set(index);
		_timelineError.set(null);
		_timelinePhaseKey.set("stage_manual_updated");
	});
	syncSelectedClipLoop(index);
	if (playerLoaded()) {
		seekPreview(target.stageStart);
	}
}

export async function copyClipRange(index: number): Promise<boolean> {
	const clip = _analysis()?.clips[index];
	if (!clip) return false;
	try {
		await Clipboard.writeText(formatRange(clip.stageStart, clip.stageEnd));
		toast.info(t("timeline_copied_range"));
		return true;
	} catch {
		return false;
	}
}

export function editClip(index: number, patch: EditClipPatch): boolean {
	const current = _analysis();
	if (!current) return false;
	try {
		const updated = purivoxNative.editClip(
			current,
			index,
			patch.enabled ?? null,
			patch.stageStart ?? null,
			patch.stageEnd ?? null,
			patch.sourceStart ?? null,
			patch.sourceEnd ?? null,
		);
		pushUndoSnapshot(current);
		batch(() => {
			_analysis.set(updated);
			_timelineError.set(null);
			_timelinePhaseKey.set("stage_manual_updated");
		});
		if (_selectedClipIndex() === index) {
			syncSelectedClipLoop(index);
		}
		return true;
	} catch {
		_timelineError.set(t("stage_invalid_edit"));
		return false;
	}
}

export function addManualClip(
	input: AddManualClipInput | undefined,
	ctx: ManualClipContext,
): boolean {
	const chosenSource =
		input?.source ?? ctx.selectedSourcePath ?? ctx.sourcePaths[0];
	if (!chosenSource) {
		toast.warning(t("warn_no_source"));
		return false;
	}

	const sourceIndex = Math.max(0, ctx.sourcePaths.indexOf(chosenSource));
	const baseDuration =
		_analysis()?.durationSeconds ?? ctx.stageDurationSeconds ?? 180;
	const prevAnalysis = _analysis();
	const current: StageAnalysis = prevAnalysis ?? {
		durationSeconds: baseDuration,
		clips: [],
		missingSources: [],
	};

	let stageStart = input?.stageStart;
	let stageEnd = input?.stageEnd;

	if (stageStart === undefined || stageEnd === undefined) {
		const gap = current.clips.find(
			(c) => c.kind === "unmatched" && c.stageEnd - c.stageStart >= 1,
		);
		if (gap) {
			stageStart = gap.stageStart;
			stageEnd = gap.stageEnd;
		} else if (current.clips.length === 0 && baseDuration > 1) {
			stageStart = 0;
			stageEnd = Math.min(30, baseDuration);
		} else {
			toast.warning(t("stage_no_room_for_clip"));
			return false;
		}
	}

	const span = Math.max(1, stageEnd - stageStart);
	const sourceStart = input?.sourceStart ?? 0;
	const sourceEnd = input?.sourceEnd ?? sourceStart + span;

	const clip: TimelineClip = {
		kind: "song",
		stageStart,
		stageEnd,
		source: chosenSource,
		sourceIndex,
		sourceStart,
		sourceEnd,
		confidence: 1,
		enabled: true,
		manual: true,
		speed: 1,
	};

	try {
		animateLayoutChange("fast");
		const updated = purivoxNative.addManualClip(current, clip);
		// Remove this source from missingSources if it was previously unmatched.
		const cleanedUpdated: StageAnalysis = {
			...updated,
			missingSources: updated.missingSources.filter((s) => s !== chosenSource),
		};
		pushUndoSnapshot(prevAnalysis);
		batch(() => {
			_analysis.set(cleanedUpdated);
			_timelineError.set(null);
			_timelinePhaseKey.set("stage_manual_added");
		});
		return true;
	} catch {
		_timelineError.set(t("stage_invalid_edit"));
		return false;
	}
}

export function removeClip(index: number): void {
	const current = _analysis();
	if (!current) return;
	const target = current.clips[index];
	if (!target?.manual) return;
	try {
		animateLayoutChange("fast");
		const updated = purivoxNative.removeManualClip(current, index);
		pushUndoSnapshot(current);
		batch(() => {
			_analysis.set(updated);
			if (_selectedClipIndex() === index) {
				_selectedClipIndex.set(null);
			}
			_timelineError.set(null);
			_timelinePhaseKey.set("stage_manual_removed");
		});
		syncSelectedClipLoop(_selectedClipIndex());
	} catch (err) {
		_timelineError.set(err instanceof Error ? err.message : String(err));
	}
}

export function undoTimeline(): boolean {
	const stack = _undoStack();
	if (stack.length === 0) return false;
	const previous = stack[stack.length - 1];
	const current = _analysis();
	animateLayoutChange("fast");
	batch(() => {
		_undoStack.set(stack.slice(0, -1));
		_redoStack.update((redo) => [...redo, cloneAnalysis(current)]);
		_analysis.set(cloneAnalysis(previous));
		_selectedClipIndex.set(null);
		_timelineError.set(null);
		_timelinePhaseKey.set("stage_manual_updated");
	});
	syncLoopRange(null);
	return true;
}

export function redoTimeline(): boolean {
	const stack = _redoStack();
	if (stack.length === 0) return false;
	const next = stack[stack.length - 1];
	const current = _analysis();
	animateLayoutChange("fast");
	batch(() => {
		_redoStack.set(stack.slice(0, -1));
		_undoStack.update((undo) => [...undo, cloneAnalysis(current)]);
		_analysis.set(cloneAnalysis(next));
		_selectedClipIndex.set(null);
		_timelineError.set(null);
		_timelinePhaseKey.set("stage_manual_updated");
	});
	syncLoopRange(null);
	return true;
}

export function resetTimelineStore(): void {
	batch(() => {
		_analysis.set(null);
		_selectedClipIndex.set(null);
		_undoStack.set([]);
		_redoStack.set([]);
		_timelineError.set(null);
		_timelinePhaseKey.set("");
	});
	syncLoopRange(null);
}
