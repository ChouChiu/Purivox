import { registerCommand } from "../../../shared/commands";
import {
	type FetchTarget,
	pickSourceFiles,
	pickSourceFolder,
	pickStageFile,
} from "./inputsStore";
import {
	busy,
	canAnalyze,
	cancelJob,
	canIsolate,
	runAnalyze,
	runIsolate,
} from "./jobStore";
import {
	availableTracks,
	cyclePreviewTrack,
	loopEnabled,
	playerLoaded,
	setLoopEnabled,
	toggleMute,
	togglePlayback,
} from "./previewStore";
import { selectedClip, selectedClipIndex, soloClip } from "./timelineStore";

let fetchDialogOpener: ((target: FetchTarget) => void) | null = null;
let waveformZoomHandler: ((delta: number) => void) | null = null;

export function openFetchDialog(target: FetchTarget = "source"): void {
	fetchDialogOpener?.(target);
}

export function registerWaveformZoomHandler(
	handler: ((delta: number) => void) | null,
): void {
	waveformZoomHandler = handler;
}

export function registerStudioCommands(
	openFetch: (target?: FetchTarget) => void,
): () => void {
	fetchDialogOpener = (target) => openFetch(target);

	const cleanups = [
		registerCommand("openStage", () => {
			void pickStageFile();
		}),
		registerCommand(
			"addSources",
			() => {
				void pickSourceFiles();
			},
			() => !busy(),
		),
		registerCommand(
			"addFolder",
			() => {
				void pickSourceFolder();
			},
			() => !busy(),
		),
		registerCommand(
			"fetchAudio",
			() => {
				openFetch("source");
			},
			() => !busy(),
		),
		registerCommand(
			"findSongs",
			() => {
				void runAnalyze();
			},
			() => canAnalyze(),
		),
		registerCommand(
			"isolateVocals",
			() => {
				void runIsolate();
			},
			() => canIsolate(),
		),
		registerCommand(
			"cancelJob",
			() => {
				cancelJob();
			},
			() => busy(),
		),
		registerCommand(
			"togglePlayback",
			() => {
				togglePlayback();
			},
			() => playerLoaded(),
		),
		registerCommand(
			"cyclePreviewTrack",
			() => {
				cyclePreviewTrack();
			},
			() => availableTracks().length >= 2,
		),
		registerCommand(
			"toggleLoop",
			() => {
				const clip = selectedClip();
				if (!clip || clip.stageEnd <= clip.stageStart) return;
				setLoopEnabled(!loopEnabled(), [clip.stageStart, clip.stageEnd]);
			},
			() => {
				const clip = selectedClip();
				return (
					playerLoaded() && clip !== null && clip.stageEnd > clip.stageStart
				);
			},
		),
		registerCommand(
			"toggleMute",
			() => {
				toggleMute();
			},
			() => playerLoaded(),
		),
		registerCommand(
			"waveformZoomIn",
			() => {
				waveformZoomHandler?.(1);
			},
			() => Boolean(waveformZoomHandler),
		),
		registerCommand(
			"waveformZoomOut",
			() => {
				waveformZoomHandler?.(-1);
			},
			() => Boolean(waveformZoomHandler),
		),
		registerCommand(
			"soloSelectedClip",
			() => {
				const idx = selectedClipIndex();
				if (idx !== null) soloClip(idx);
			},
			() => {
				const clip = selectedClip();
				return !busy() && clip !== null && clip.kind !== "unmatched";
			},
		),
	];

	return () => {
		for (const dispose of cleanups) dispose();
		fetchDialogOpener = null;
	};
}
