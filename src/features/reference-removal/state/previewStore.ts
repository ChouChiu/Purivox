import { batch, signal } from "nsh";
import { createAudioPlayer } from "../../../shared/audio/nativeClient";
import type {
	AudioPlayerLike,
	PlaybackState,
	TrackSlot,
} from "../../../shared/audio/types";

const TRACK_ORDER: readonly TrackSlot[] = ["vocal", "backing", "stage"];

const _playerLoaded = signal<boolean>(false);
const _activeTrack = signal<TrackSlot>("vocal");
const _availableTracks = signal<TrackSlot[]>([]);
const _playing = signal<boolean>(false);
const _positionSeconds = signal<number>(0);
const _durationSeconds = signal<number>(0);
const _volume = signal<number>(1);
const _muted = signal<boolean>(false);
const _loopEnabled = signal<boolean>(false);
const _loopRange = signal<[number, number] | null>(null);
const _levelLeft = signal<number>(0);
const _levelRight = signal<number>(0);

let playerInstance: AudioPlayerLike | null = null;
let unsubscribePlayer: (() => void) | null = null;
let playbackTickerId: ReturnType<typeof setInterval> | null = null;

function stopPlaybackTicker(): void {
	if (playbackTickerId !== null) {
		clearInterval(playbackTickerId);
		playbackTickerId = null;
	}
}

function syncPlaybackTicker(isPlaying: boolean): void {
	if (!isPlaying) {
		stopPlaybackTicker();
		return;
	}
	if (playbackTickerId !== null) return;
	playbackTickerId = setInterval(() => {
		if (!playerInstance) {
			stopPlaybackTicker();
			return;
		}
		try {
			const next = playerInstance.state?.();
			if (next) applyPlaybackState(next);
		} catch {
			stopPlaybackTicker();
		}
	}, 60);
}

function applyPlaybackState(state: PlaybackState): void {
	batch(() => {
		_playerLoaded.set(state.loaded);
		_playing.set(state.playing);
		_activeTrack.set(state.activeTrack);
		_availableTracks.set([...state.availableTracks]);
		_positionSeconds.set(state.positionSeconds);
		if (state.durationSeconds > 0 || !state.loaded) {
			_durationSeconds.set(state.durationSeconds);
		}
		_volume.set(state.volume);
		_muted.set(state.muted);
		_levelLeft.set(state.playing ? (state.levelLeft ?? 0) : 0);
		_levelRight.set(state.playing ? (state.levelRight ?? 0) : 0);
	});
	syncPlaybackTicker(state.playing);
}

function ensurePlayer(): AudioPlayerLike {
	if (!playerInstance) {
		playerInstance = createAudioPlayer();
		unsubscribePlayer = playerInstance.onStateChange(applyPlaybackState);
	}
	return playerInstance;
}

function pushLoopRangeToPlayer(): void {
	if (!playerInstance?.setLoopRange) return;
	const range = _loopEnabled() ? _loopRange() : null;
	if (range && range[1] > range[0]) {
		playerInstance.setLoopRange(range[0], range[1]);
	} else {
		playerInstance.setLoopRange(null, null);
	}
}

export const playerLoaded = (): boolean => _playerLoaded();
export const activeTrack = (): TrackSlot => _activeTrack();
export const availableTracks = (): TrackSlot[] => _availableTracks();
export const playing = (): boolean => _playing();
export const positionSeconds = (): number => _positionSeconds();
export const durationSeconds = (): number => _durationSeconds();
export const volume = (): number => _volume();
export const muted = (): boolean => _muted();
export const loopEnabled = (): boolean => _loopEnabled();
export const loopRange = (): [number, number] | null => _loopRange();
export const levelLeft = (): number => _levelLeft();
export const levelRight = (): number => _levelRight();

export function setFallbackDuration(seconds: number): void {
	if (seconds > 0 && _durationSeconds() <= 0) {
		_durationSeconds.set(seconds);
	}
}

export async function loadPreviewTracks(
	stage?: string | null,
	vocal?: string | null,
	backing?: string | null,
	fallbackDuration?: number,
): Promise<void> {
	const player = ensurePlayer();
	try {
		const state = await player.loadTracks(
			stage ?? null,
			vocal ?? null,
			backing ?? null,
		);
		applyPlaybackState(state);
		if (
			state.durationSeconds <= 0 &&
			fallbackDuration &&
			fallbackDuration > 0
		) {
			_durationSeconds.set(fallbackDuration);
		}
		pushLoopRangeToPlayer();
	} catch {
		// Preview backend may be unavailable in headless tests; keep studio usable.
	}
}

export function setActiveTrack(slot: TrackSlot): void {
	if (!_availableTracks().includes(slot)) return;
	ensurePlayer().setActiveTrack(slot);
}

export function playPreview(): void {
	if (!_playerLoaded()) return;
	ensurePlayer().play();
}

export function pausePreview(): void {
	ensurePlayer().pause();
}

export function togglePlayback(): void {
	if (!_playerLoaded()) return;
	ensurePlayer().toggle();
}

export function stopPreview(): void {
	const player = ensurePlayer();
	player.pause();
	player.seek(0);
}

export function seekPreview(seconds: number): void {
	if (!_playerLoaded()) return;
	const max = Math.max(0, _durationSeconds());
	const clamped =
		max > 0 ? Math.max(0, Math.min(max, seconds)) : Math.max(0, seconds);
	ensurePlayer().seek(clamped);
}

export function nudgePreview(deltaSeconds: number): void {
	if (!_playerLoaded()) return;
	seekPreview(_positionSeconds() + deltaSeconds);
}

export function setVolume(next: number): void {
	const clamped = Math.max(0, Math.min(1, next));
	ensurePlayer().setVolume(clamped);
}

export function toggleMute(): void {
	ensurePlayer().setMuted(!_muted());
}

export function cyclePreviewTrack(): void {
	const available = _availableTracks();
	const ordered = TRACK_ORDER.filter((slot) => available.includes(slot));
	if (ordered.length < 2) return;
	const idx = ordered.indexOf(_activeTrack());
	const next = ordered[(idx + 1) % ordered.length];
	setActiveTrack(next);
}

export function setLoopEnabled(
	enabled: boolean,
	range?: [number, number] | null,
): void {
	batch(() => {
		_loopEnabled.set(enabled);
		if (range !== undefined) {
			_loopRange.set(range);
		}
	});
	pushLoopRangeToPlayer();
}

export function syncLoopRange(range: [number, number] | null): void {
	_loopRange.set(range);
	pushLoopRangeToPlayer();
}

export function setLoopStartAtPlayhead(): void {
	if (!_playerLoaded()) return;
	const pos = Math.max(0, _positionSeconds());
	const dur = Math.max(pos + 0.5, _durationSeconds());
	const current = _loopRange();
	const end =
		current && current[1] > pos + 0.25 ? current[1] : Math.min(dur, pos + 10);
	setLoopEnabled(true, [pos, end]);
}

export function setLoopEndAtPlayhead(): void {
	if (!_playerLoaded()) return;
	const pos = Math.max(0.25, _positionSeconds());
	const current = _loopRange();
	const start =
		current && current[0] < pos - 0.25 ? current[0] : Math.max(0, pos - 10);
	if (pos > start + 0.1) {
		setLoopEnabled(true, [start, pos]);
	}
}

export function resetPreviewStore(): void {
	stopPlaybackTicker();
	if (unsubscribePlayer) {
		try {
			unsubscribePlayer();
		} catch {
			// Ignore if native player already disposed.
		}
		unsubscribePlayer = null;
	}
	if (playerInstance) {
		try {
			playerInstance.unload?.();
			playerInstance.dispose();
		} catch {
			// Ignore if native player already disposed.
		}
		playerInstance = null;
	}
	batch(() => {
		_playerLoaded.set(false);
		_activeTrack.set("vocal");
		_availableTracks.set([]);
		_playing.set(false);
		_positionSeconds.set(0);
		_durationSeconds.set(0);
		_volume.set(1);
		_muted.set(false);
		_loopEnabled.set(false);
		_loopRange.set(null);
		_levelLeft.set(0);
		_levelRight.set(0);
	});
}
