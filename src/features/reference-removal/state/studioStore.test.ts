import { describe, expect, test } from "nsh/test";
import { setNativeAdapter } from "../../../shared/audio/nativeClient";
import type {
	AudioPlayerLike,
	AudioProbe,
	IsolationResult,
	PlaybackState,
	StageAnalysis,
	TrackSlot,
	WaveformPeaks,
} from "../../../shared/audio/types";
import { isCommandEnabled, runCommand } from "../../../shared/commands";
import { studioStore } from "./studioStore";

describe("studioStore", () => {
	test("defaults to strength 100, supports smart drop, undo/redo, and clip loop", async () => {
		studioStore.resetStudioStore();

		const durations: Record<string, number> = {
			"/tmp/stage.wav": 120,
			"/tmp/short_song.wav": 45,
			"/tmp/long_concert.wav": 360,
			"/tmp/song_a.wav": 60,
		};

		const makeProbe = (path: string): AudioProbe => ({
			supported: true,
			path,
			sampleRate: 48000,
			channels: 2,
			frames: 48000 * (durations[path] ?? 120),
			durationSeconds: durations[path] ?? 120,
			bitDepth: 24,
			format: "wav",
			fileSize: 1024 * 1024,
		});

		const mockWave: WaveformPeaks = {
			buckets: 4,
			durationSeconds: 120,
			mins: [-0.5, -0.8, -0.3, -0.6],
			maxs: [0.5, 0.8, 0.3, 0.6],
			rms: [0.25, 0.4, 0.15, 0.3],
		};

		const mockVocalWave: WaveformPeaks = {
			buckets: 4,
			durationSeconds: 120,
			mins: [-0.3, -0.5, -0.2, -0.4],
			maxs: [0.3, 0.5, 0.2, 0.4],
			rms: [0.16, 0.26, 0.1, 0.2],
		};

		const mockBackingWave: WaveformPeaks = {
			buckets: 4,
			durationSeconds: 120,
			mins: [-0.25, -0.45, -0.15, -0.3],
			maxs: [0.25, 0.45, 0.15, 0.3],
			rms: [0.12, 0.22, 0.08, 0.15],
		};

		const mockAnalysis: StageAnalysis = {
			durationSeconds: 120,
			clips: [
				{
					kind: "song",
					stageStart: 0,
					stageEnd: 60,
					source: "/tmp/song_a.wav",
					sourceIndex: 0,
					sourceStart: 0,
					sourceEnd: 60,
					confidence: 0.94,
					enabled: true,
					manual: false,
					speed: 1,
				},
				{
					kind: "unmatched",
					stageStart: 60,
					stageEnd: 120,
					source: null,
					sourceIndex: null,
					sourceStart: 0,
					sourceEnd: 0,
					confidence: 0,
					enabled: false,
					manual: false,
					speed: 1,
				},
			],
			missingSources: ["/tmp/missing_song.wav"],
		};

		const mockResult: IsolationResult = {
			analysis: mockAnalysis,
			outputs: ["/tmp/stage_vocals.wav", "/tmp/stage_backing.wav"],
			audioStats: [
				{
					path: "/tmp/stage_vocals.wav",
					durationSeconds: 120,
					sampleRate: 48000,
					channels: 2,
					bitDepth: 24,
					peakDbfs: -1.2,
					rmsDbfs: -16.4,
					fileSize: 2048 * 1024,
				},
				{
					path: "/tmp/stage_backing.wav",
					durationSeconds: 120,
					sampleRate: 48000,
					channels: 2,
					bitDepth: 24,
					peakDbfs: -2.0,
					rmsDbfs: -12.0,
					fileSize: 2048 * 1024,
				},
			],
			elapsedMs: 1250,
			stageRmsDbfs: -9.8,
			outputWaveforms: [mockVocalWave, mockBackingWave],
		};

		let lastLoopRange: [number | null, number | null] = [null, null];

		const makeMockPlayer = (): AudioPlayerLike => {
			let state: PlaybackState = {
				loaded: false,
				playing: false,
				activeTrack: "vocal",
				availableTracks: [],
				positionSeconds: 0,
				durationSeconds: 120,
				volume: 1,
				muted: false,
			};
			const listeners = new Set<(s: PlaybackState) => void>();
			const emit = () => {
				for (const l of listeners) {
					l({ ...state, availableTracks: [...state.availableTracks] });
				}
			};
			return {
				async loadTracks(stage, vocal, backing) {
					const avail: TrackSlot[] = [];
					if (vocal) avail.push("vocal");
					if (backing) avail.push("backing");
					if (stage) avail.push("stage");
					state = {
						...state,
						loaded: avail.length > 0,
						availableTracks: avail,
						activeTrack: avail[0] ?? "vocal",
					};
					emit();
					return state;
				},
				setActiveTrack(track) {
					state = { ...state, activeTrack: track };
					emit();
				},
				play() {
					state = { ...state, playing: true };
					emit();
				},
				pause() {
					state = { ...state, playing: false };
					emit();
				},
				toggle() {
					state = { ...state, playing: !state.playing };
					emit();
				},
				seek(sec) {
					state = { ...state, positionSeconds: sec };
					emit();
				},
				setVolume(vol) {
					state = { ...state, volume: vol };
					emit();
				},
				setMuted(m) {
					state = { ...state, muted: m };
					emit();
				},
				setLoopRange(start, end) {
					lastLoopRange = [start ?? null, end ?? null];
				},
				onStateChange(listener) {
					listeners.add(listener);
					return () => listeners.delete(listener);
				},
				dispose() {
					listeners.clear();
				},
			};
		};

		setNativeAdapter({
			createAudioPlayer: makeMockPlayer,
			purivox: {
				probeAudio: async (path) => makeProbe(path),
				computeWaveform: async () => mockWave,
				analyzeStage: async (_req, _handle, onProgress) => {
					onProgress({
						value: 50,
						key: "stage_fingerprinting",
						values: {},
					});
					return mockAnalysis;
				},
				runIsolation: async (_req, _handle, onProgress) => {
					onProgress({
						value: 75,
						key: "processing",
						values: {},
					});
					return mockResult;
				},
			},
		});

		try {
			let fetchedTarget: string | undefined;
			const disposeCommands = studioStore.registerStudioCommands((target) => {
				fetchedTarget = target;
			});

			// Default parameters: Max cancellation (100%)
			expect(studioStore.strength()).toBe(100);
			expect(studioStore.align()).toBe(true);
			expect(studioStore.tracks()).toBe("both");

			// Strength updates
			studioStore.setStrength(80);
			expect(studioStore.strength()).toBe(80);
			studioStore.setStrength(60);
			expect(studioStore.strength()).toBe(60);
			studioStore.setStrength(100);
			expect(studioStore.strength()).toBe(100);

			// Smart multi-file drop assigns longest file as Stage and rest as Sources
			let switchedToStudio = false;
			await studioStore.handleSmartFileDrop(
				["/tmp/short_song.wav", "/tmp/long_concert.wav"],
				() => {
					switchedToStudio = true;
				},
			);
			expect(switchedToStudio).toBe(true);
			expect(studioStore.stagePath()).toBe("/tmp/long_concert.wav");
			expect(studioStore.sourcePaths()).toEqual(["/tmp/short_song.wav"]);

			// Subsequent drop when Stage is already loaded appends to Sources
			await studioStore.handleSmartFileDrop(["/tmp/song_a.wav"]);
			expect(studioStore.sourcePaths()).toEqual([
				"/tmp/short_song.wav",
				"/tmp/song_a.wav",
			]);

			// Load session replaces cleanly
			await studioStore.loadSession("/tmp/stage.wav", ["/tmp/song_a.wav"]);
			expect(studioStore.stagePath()).toBe("/tmp/stage.wav");
			expect(studioStore.sourcePaths()).toEqual(["/tmp/song_a.wav"]);
			expect(studioStore.stageProbe()?.sampleRate).toBe(48000);
			expect(studioStore.stageWaveform()?.buckets).toBe(4);
			expect(studioStore.canAnalyze()).toBe(true);
			expect(studioStore.canIsolate()).toBe(true);

			// Run analysis and test Undo / Redo on timeline edits
			const analyzed = await studioStore.runAnalyze();
			expect(analyzed?.clips.length).toBe(2);
			expect(studioStore.canUndo()).toBe(false);

			studioStore.toggleClip(0);
			expect(studioStore.clips()[0].enabled).toBe(false);
			expect(studioStore.canUndo()).toBe(true);

			expect(studioStore.undoTimeline()).toBe(true);
			expect(studioStore.clips()[0].enabled).toBe(true);
			expect(studioStore.canRedo()).toBe(true);

			expect(studioStore.redoTimeline()).toBe(true);
			expect(studioStore.clips()[0].enabled).toBe(false);

			const edited = studioStore.editClip(0, { stageStart: 2, stageEnd: 58 });
			expect(edited).toBe(true);
			expect(studioStore.clips()[0].stageStart).toBe(2);
			expect(studioStore.clips()[0].stageEnd).toBe(58);

			// Loop selected clip forwards range to player.setLoopRange
			studioStore.selectClip(0);
			studioStore.setLoopEnabled(true, [2, 58]);
			expect(lastLoopRange).toEqual([2, 58]);
			studioStore.setLoopEnabled(false);
			expect(lastLoopRange).toEqual([null, null]);

			// Manual clip add + remove
			const added = studioStore.addManualClip();
			expect(added).toBe(true);
			const manualIdx = studioStore.clips().findIndex((c) => c.manual);
			expect(manualIdx).toBeGreaterThanOrEqual(0);
			studioStore.removeClip(manualIdx);
			expect(studioStore.clips().some((c) => c.manual)).toBe(false);

			// Batch enable/disable & solo segment controls leave unmatched intervals untouched
			const matchedIdx = studioStore
				.clips()
				.findIndex((c) => c.kind !== "unmatched");
			const unmatchedIdx = studioStore
				.clips()
				.findIndex((c) => c.kind === "unmatched");
			expect(matchedIdx).toBeGreaterThanOrEqual(0);
			expect(unmatchedIdx).toBeGreaterThanOrEqual(0);

			studioStore.setAllClipsEnabled(false);
			expect(studioStore.clips()[matchedIdx].enabled).toBe(false);
			expect(studioStore.clips()[unmatchedIdx].enabled).toBe(false);
			studioStore.setAllClipsEnabled(true);
			expect(studioStore.clips()[matchedIdx].enabled).toBe(true);
			expect(studioStore.clips()[unmatchedIdx].enabled).toBe(false);

			studioStore.soloClip(matchedIdx);
			expect(studioStore.selectedClipIndex()).toBe(matchedIdx);
			expect(studioStore.clips()[matchedIdx].enabled).toBe(true);
			expect(studioStore.loopRange()).toEqual([2, 58]);
			studioStore.setLoopEnabled(true);
			expect(lastLoopRange).toEqual([2, 58]);

			// Custom backing path override & reset to derived default
			studioStore.setBackingPath("/tmp/custom_backing.wav", true);
			expect(studioStore.backingPath()).toBe("/tmp/custom_backing.wav");
			expect(studioStore.backingPathUserEdited()).toBe(true);
			studioStore.resetBackingPathToDefault();
			expect(studioStore.backingPathUserEdited()).toBe(false);
			expect(studioStore.backingPath()).not.toBe("/tmp/custom_backing.wav");

			// Run isolation and verify primary-first preview track cycle + output waveforms/stageRmsDbfs
			const isolated = await studioStore.runIsolate();
			expect(isolated?.outputs.length).toBe(2);
			expect(isolated?.stageRmsDbfs).toBe(-9.8);
			expect(studioStore.vocalWaveform()?.buckets).toBe(4);
			expect(studioStore.backingWaveform()?.buckets).toBe(4);
			expect(studioStore.lastResult()?.elapsedMs).toBe(1250);
			expect(studioStore.playerLoaded()).toBe(true);
			expect(studioStore.activeTrack()).toBe("vocal");
			studioStore.cyclePreviewTrack();
			expect(studioStore.activeTrack()).toBe("backing");
			studioStore.cyclePreviewTrack();
			expect(studioStore.activeTrack()).toBe("stage");

			// Command integration
			expect(isCommandEnabled("fetchAudio")).toBe(true);
			runCommand("fetchAudio");
			expect(fetchedTarget).toBe("source");

			disposeCommands();
		} finally {
			setNativeAdapter(null);
			studioStore.resetStudioStore();
		}
	});
});
