import { purivoxNative } from "./nativeClient";
import type { AudioPlayerLike, PlaybackState, TrackSlot } from "./types";
import { getCachedWebAudioBuffer } from "./webBridge";

interface AudioParamLike {
	value: number;
	cancelScheduledValues?(cancelTime: number): void;
	setValueAtTime?(value: number, startTime: number): void;
	linearRampToValueAtTime?(value: number, endTime: number): void;
}

interface AudioNodeLike {
	connect(destination: AudioNodeLike, output?: number, input?: number): void;
	disconnect?(): void;
}

interface AudioBufferLike {
	readonly duration: number;
	readonly numberOfChannels: number;
	readonly sampleRate: number;
	readonly length: number;
	getChannelData?(channel: number): Float32Array;
}

interface AudioBufferSourceNodeLike extends AudioNodeLike {
	buffer: AudioBufferLike | null;
	loop: boolean;
	loopStart: number;
	loopEnd: number;
	start(when?: number, offset?: number): void;
	stop(when?: number): void;
}

interface GainNodeLike extends AudioNodeLike {
	readonly gain: AudioParamLike;
}

interface AnalyserNodeLike extends AudioNodeLike {
	fftSize: number;
	getFloatTimeDomainData(array: Float32Array): void;
}

interface AudioContextLike {
	readonly currentTime: number;
	readonly destination: AudioNodeLike;
	readonly state?: string;
	resume?: () => Promise<void> | void;
	close?: () => Promise<void> | void;
	decodeAudioData(audioData: ArrayBuffer): Promise<AudioBufferLike>;
	createBuffer?(
		numberOfChannels: number,
		length: number,
		sampleRate: number,
	): AudioBufferLike;
	createBufferSource(): AudioBufferSourceNodeLike;
	createGain(): GainNodeLike;
	createChannelSplitter?(numberOfOutputs?: number): AudioNodeLike;
	createAnalyser?(): AnalyserNodeLike;
}

type AudioContextConstructor = new () => AudioContextLike;

interface WebAudioGlobal {
	AudioContext?: AudioContextConstructor;
	webkitAudioContext?: AudioContextConstructor;
}

const SLOT_ORDER: readonly TrackSlot[] = ["stage", "vocal", "backing"];
const CROSSFADE_SECONDS = 0.012;
const METER_FFT_SIZE = 256;
const WAV_HEADER_PROBE_BYTES = 4096;
const VFS_AUDIO_CHUNK_BYTES = 4 * 1024 * 1024;

interface PcmWavHeader {
	channels: number;
	sampleRate: number;
	bitsPerSample: 16 | 24;
	dataOffset: number;
	totalFrames: number;
}

function parsePcmWavHeader(
	header: Uint8Array,
	fileSize: number,
): PcmWavHeader | null {
	if (header.byteLength < 44) return null;
	// "RIFF" ... "WAVE"
	if (
		header[0] !== 0x52 ||
		header[1] !== 0x49 ||
		header[2] !== 0x46 ||
		header[3] !== 0x46 ||
		header[8] !== 0x57 ||
		header[9] !== 0x41 ||
		header[10] !== 0x56 ||
		header[11] !== 0x45
	) {
		return null;
	}
	const view = new DataView(
		header.buffer,
		header.byteOffset,
		header.byteLength,
	);
	let offset = 12;
	let audioFormat = 0;
	let channels = 0;
	let sampleRate = 0;
	let bitsPerSample = 0;
	while (offset + 8 <= header.byteLength) {
		const id0 = header[offset];
		const id1 = header[offset + 1];
		const id2 = header[offset + 2];
		const id3 = header[offset + 3];
		const chunkSize = view.getUint32(offset + 4, true);
		const bodyStart = offset + 8;
		// "fmt "
		if (id0 === 0x66 && id1 === 0x6d && id2 === 0x74 && id3 === 0x20) {
			if (bodyStart + 16 > header.byteLength) return null;
			audioFormat = view.getUint16(bodyStart, true);
			channels = view.getUint16(bodyStart + 2, true);
			sampleRate = view.getUint32(bodyStart + 4, true);
			bitsPerSample = view.getUint16(bodyStart + 14, true);
		} else if (id0 === 0x64 && id1 === 0x61 && id2 === 0x74 && id3 === 0x61) {
			// "data"
			if (
				audioFormat !== 1 ||
				(bitsPerSample !== 16 && bitsPerSample !== 24) ||
				channels < 1 ||
				channels > 2 ||
				sampleRate <= 0
			) {
				return null;
			}
			const frameBytes = channels * (bitsPerSample / 8);
			const availBytes = Math.min(chunkSize, Math.max(0, fileSize - bodyStart));
			const totalFrames = Math.floor(availBytes / frameBytes);
			if (totalFrames <= 0) return null;
			return {
				channels,
				sampleRate,
				bitsPerSample,
				dataOffset: bodyStart,
				totalFrames,
			};
		}
		offset = bodyStart + chunkSize + (chunkSize & 1);
	}
	return null;
}

function decodePcmWavChunked(
	audioCtx: AudioContextLike,
	path: string,
	fileSize: number,
	readChunk: (p: string, off: number, len: number) => Uint8Array,
): AudioBufferLike | null {
	if (typeof audioCtx.createBuffer !== "function") return null;
	const probe = readChunk(path, 0, Math.min(WAV_HEADER_PROBE_BYTES, fileSize));
	const hdr = parsePcmWavHeader(probe, fileSize);
	if (!hdr) return null;

	const buffer = audioCtx.createBuffer(
		hdr.channels,
		hdr.totalFrames,
		hdr.sampleRate,
	);
	if (typeof buffer.getChannelData !== "function") return null;
	const ch0 = buffer.getChannelData(0);
	const ch1 = hdr.channels > 1 ? buffer.getChannelData(1) : null;

	const frameBytes = hdr.channels * (hdr.bitsPerSample / 8);
	const chunkFramesMax = Math.max(
		1,
		Math.floor(VFS_AUDIO_CHUNK_BYTES / frameBytes),
	);
	const chunkByteStep = chunkFramesMax * frameBytes;
	const totalDataBytes = hdr.totalFrames * frameBytes;
	let framePos = 0;

	for (let rel = 0; rel < totalDataBytes; rel += chunkByteStep) {
		const byteLen = Math.min(chunkByteStep, totalDataBytes - rel);
		const chunk = readChunk(path, hdr.dataOffset + rel, byteLen);
		const framesInChunk = Math.min(
			Math.floor(chunk.byteLength / frameBytes),
			hdr.totalFrames - framePos,
		);
		if (framesInChunk <= 0) break;

		if (hdr.bitsPerSample === 16) {
			const inv16 = 1 / 32_768;
			let p = 0;
			if (ch1) {
				for (let i = 0; i < framesInChunk; i++) {
					const s0 = ((chunk[p] | (chunk[p + 1] << 8)) << 16) >> 16;
					const s1 = ((chunk[p + 2] | (chunk[p + 3] << 8)) << 16) >> 16;
					ch0[framePos + i] = s0 * inv16;
					ch1[framePos + i] = s1 * inv16;
					p += 4;
				}
			} else {
				for (let i = 0; i < framesInChunk; i++) {
					const s0 = ((chunk[p] | (chunk[p + 1] << 8)) << 16) >> 16;
					ch0[framePos + i] = s0 * inv16;
					p += 2;
				}
			}
		} else {
			const inv24 = 1 / 8_388_608;
			let p = 0;
			if (ch1) {
				for (let i = 0; i < framesInChunk; i++) {
					const s0 =
						((chunk[p] | (chunk[p + 1] << 8) | (chunk[p + 2] << 16)) << 8) >> 8;
					const s1 =
						((chunk[p + 3] | (chunk[p + 4] << 8) | (chunk[p + 5] << 16)) <<
							8) >>
						8;
					ch0[framePos + i] = s0 * inv24;
					ch1[framePos + i] = s1 * inv24;
					p += 6;
				}
			} else {
				for (let i = 0; i < framesInChunk; i++) {
					const s0 =
						((chunk[p] | (chunk[p + 1] << 8) | (chunk[p + 2] << 16)) << 8) >> 8;
					ch0[framePos + i] = s0 * inv24;
					p += 3;
				}
			}
		}
		framePos += framesInChunk;
	}

	return buffer;
}

interface ActivePlaybackNodes {
	masterGain: GainNodeLike;
	splitter: AudioNodeLike | null;
	analyserL: AnalyserNodeLike | null;
	analyserR: AnalyserNodeLike | null;
	tracks: Partial<
		Record<TrackSlot, { source: AudioBufferSourceNodeLike; gain: GainNodeLike }>
	>;
}

/**
 * Synchronized multi-track Web Audio API player matching desktop `cpal` semantics:
 * instant de-clicked A/B/C track switching, seek, A/B loop, volume/mute, and stereo meters.
 */
export function createWebAudioPlayer(): AudioPlayerLike & {
	state(): PlaybackState;
	unload(): void;
	setLoopRange(start?: number | null, end?: number | null): void;
} {
	let ctx: AudioContextLike | null = null;
	let loadSeq = 0;

	let buffers: Partial<Record<TrackSlot, AudioBufferLike>> = {};
	let cachedStageMeta: { path: string; byteLength: number } | null = null;

	let activeTrack: TrackSlot = "vocal";
	let durationSeconds = 0;
	let positionSeconds = 0;
	let playing = false;
	let volume = 1;
	let muted = false;
	let loopStartSeconds: number | null = null;
	let loopEndSeconds: number | null = null;

	let startedCtxTime = 0;
	let startedOffset = 0;
	let activeNodes: ActivePlaybackNodes | null = null;
	let meterScratch: Float32Array | null = null;

	const listeners = new Set<(state: PlaybackState) => void>();

	function ensureContext(): AudioContextLike | null {
		if (ctx) return ctx;
		const webGlobal = globalThis as unknown as WebAudioGlobal;
		const AudioCtx = webGlobal.AudioContext ?? webGlobal.webkitAudioContext;
		if (!AudioCtx) return null;
		ctx = new AudioCtx();
		return ctx;
	}

	function availableTracks(): TrackSlot[] {
		const out: TrackSlot[] = [];
		for (const slot of SLOT_ORDER) {
			if (buffers[slot]) out.push(slot);
		}
		return out;
	}

	function isLoopActive(): boolean {
		return (
			loopStartSeconds !== null &&
			loopEndSeconds !== null &&
			loopEndSeconds > loopStartSeconds
		);
	}

	function computePositionAndHandleEnd(): number {
		if (!playing || !ctx) return positionSeconds;
		const elapsed = Math.max(0, ctx.currentTime - startedCtxTime);
		const raw = startedOffset + elapsed;
		if (
			isLoopActive() &&
			loopStartSeconds !== null &&
			loopEndSeconds !== null
		) {
			const span = loopEndSeconds - loopStartSeconds;
			if (span > 0 && raw >= loopStartSeconds) {
				const wrapped = loopStartSeconds + ((raw - loopStartSeconds) % span);
				return Math.max(0, Math.min(durationSeconds, wrapped));
			}
			return Math.max(0, Math.min(durationSeconds, raw));
		}
		if (durationSeconds > 0 && raw >= durationSeconds) {
			stopActiveNodes();
			playing = false;
			positionSeconds = durationSeconds;
			emitState();
			return positionSeconds;
		}
		return Math.max(0, Math.min(durationSeconds, raw));
	}

	function readMeterLevel(analyser: AnalyserNodeLike | null): number {
		if (!playing || !analyser) return 0;
		if (!meterScratch || meterScratch.length !== analyser.fftSize) {
			meterScratch = new Float32Array(analyser.fftSize);
		}
		try {
			analyser.getFloatTimeDomainData(meterScratch);
			let sumSq = 0;
			let peak = 0;
			for (let i = 0; i < meterScratch.length; i++) {
				const s = meterScratch[i];
				const abs = s < 0 ? -s : s;
				if (abs > peak) peak = abs;
				sumSq += s * s;
			}
			const rms = Math.sqrt(sumSq / meterScratch.length);
			// Blend RMS and peak to match responsive studio VU meters in [0, 1].
			return Math.max(0, Math.min(1, rms * 1.4 + peak * 0.35));
		} catch {
			return 0;
		}
	}

	function buildSnapshot(overridePosition?: number): PlaybackState {
		const tracks = availableTracks();
		const pos =
			overridePosition !== undefined
				? Math.max(0, Math.min(durationSeconds, overridePosition))
				: positionSeconds;
		return {
			loaded: tracks.length > 0,
			playing,
			activeTrack,
			availableTracks: tracks,
			positionSeconds: pos,
			durationSeconds,
			volume,
			muted,
			loopStartSeconds,
			loopEndSeconds,
			levelLeft: readMeterLevel(activeNodes?.analyserL ?? null),
			levelRight: readMeterLevel(activeNodes?.analyserR ?? null),
		};
	}

	function emitState(): void {
		const snapshot = buildSnapshot();
		for (const listener of listeners) {
			listener(snapshot);
		}
	}

	function stopActiveNodes(): void {
		if (!activeNodes) return;
		const current = activeNodes;
		activeNodes = null;
		for (const slot of SLOT_ORDER) {
			const pair = current.tracks[slot];
			if (!pair) continue;
			try {
				pair.source.stop();
			} catch {
				// Ignore if source already ended or was never started.
			}
			try {
				pair.source.disconnect?.();
			} catch {
				// Ignore disconnect errors.
			}
			try {
				pair.gain.disconnect?.();
			} catch {
				// Ignore disconnect errors.
			}
		}
		try {
			current.masterGain.disconnect?.();
		} catch {
			// Ignore disconnect errors.
		}
		try {
			current.splitter?.disconnect?.();
		} catch {
			// Ignore disconnect errors.
		}
		try {
			current.analyserL?.disconnect?.();
		} catch {
			// Ignore disconnect errors.
		}
		try {
			current.analyserR?.disconnect?.();
		} catch {
			// Ignore disconnect errors.
		}
	}

	function startPlaybackAt(offsetSeconds: number): boolean {
		const audioCtx = ensureContext();
		const tracks = availableTracks();
		if (!audioCtx || tracks.length === 0 || durationSeconds <= 0) {
			return false;
		}
		stopActiveNodes();
		void audioCtx.resume?.();

		const masterGain = audioCtx.createGain();
		masterGain.gain.value = muted ? 0 : volume;
		masterGain.connect(audioCtx.destination);

		let splitter: AudioNodeLike | null = null;
		let analyserL: AnalyserNodeLike | null = null;
		let analyserR: AnalyserNodeLike | null = null;
		if (
			typeof audioCtx.createChannelSplitter === "function" &&
			typeof audioCtx.createAnalyser === "function"
		) {
			splitter = audioCtx.createChannelSplitter(2);
			analyserL = audioCtx.createAnalyser();
			analyserR = audioCtx.createAnalyser();
			analyserL.fftSize = METER_FFT_SIZE;
			analyserR.fftSize = METER_FFT_SIZE;
			masterGain.connect(splitter);
			splitter.connect(analyserL, 0, 0);
			splitter.connect(analyserR, 1, 0);
		}

		const looping = isLoopActive();
		const startWhen = audioCtx.currentTime;
		const trackNodes: ActivePlaybackNodes["tracks"] = {};

		for (const slot of tracks) {
			const buffer = buffers[slot];
			if (!buffer) continue;
			const source = audioCtx.createBufferSource();
			source.buffer = buffer;
			if (looping && loopStartSeconds !== null && loopEndSeconds !== null) {
				source.loop = true;
				source.loopStart = Math.max(
					0,
					Math.min(loopStartSeconds, buffer.duration),
				);
				source.loopEnd = Math.max(
					source.loopStart + 0.01,
					Math.min(loopEndSeconds, buffer.duration),
				);
			}
			const gain = audioCtx.createGain();
			gain.gain.value = slot === activeTrack ? 1 : 0;
			source.connect(gain);
			gain.connect(masterGain);
			trackNodes[slot] = { source, gain };
		}

		const safeOffset = Math.max(0, Math.min(durationSeconds, offsetSeconds));
		for (const slot of tracks) {
			const buffer = buffers[slot];
			const pair = trackNodes[slot];
			if (!buffer || !pair) continue;
			const trackOffset = Math.min(
				safeOffset,
				Math.max(0, buffer.duration - 0.001),
			);
			pair.source.start(startWhen, trackOffset);
		}

		activeNodes = {
			masterGain,
			splitter,
			analyserL,
			analyserR,
			tracks: trackNodes,
		};
		startedCtxTime = startWhen;
		startedOffset = safeOffset;
		positionSeconds = safeOffset;
		playing = true;
		return true;
	}

	async function decodeVirtualTrack(
		path: string | null | undefined,
		reuseStage: boolean,
	): Promise<{ buffer: AudioBufferLike; byteLength: number } | null> {
		const trimmed = path?.trim();
		if (!trimmed) return null;
		const cached = getCachedWebAudioBuffer(trimmed);
		if (cached) {
			return { buffer: cached, byteLength: 0 };
		}

		// Fast path: check cached stage size without copying any bytes out of wasm32 VFS.
		const sizeFn = purivoxNative.virtualFileSize;
		const chunkFn = purivoxNative.readVirtualFileChunk;
		const knownSize = sizeFn ? sizeFn(trimmed) : null;
		if (
			reuseStage &&
			knownSize !== null &&
			cachedStageMeta &&
			cachedStageMeta.path === trimmed &&
			cachedStageMeta.byteLength === knownSize &&
			buffers.stage
		) {
			return { buffer: buffers.stage, byteLength: knownSize };
		}

		const audioCtx = ensureContext();
		if (!audioCtx) return null;

		// Streaming zero-full-copy decode for standard 16/24-bit PCM WAV outputs.
		if (knownSize !== null && knownSize > 0 && chunkFn) {
			try {
				const direct = decodePcmWavChunked(
					audioCtx,
					trimmed,
					knownSize,
					chunkFn,
				);
				if (direct) {
					return { buffer: direct, byteLength: knownSize };
				}
			} catch {
				// Fall through to browser decodeAudioData for non-PCM or unusual WAV containers.
			}
		}

		const readFn = purivoxNative.readVirtualFile;
		if (!readFn) return null;
		let bytes: Uint8Array;
		try {
			bytes = readFn(trimmed);
		} catch {
			return null;
		}
		if (bytes.byteLength === 0) return null;
		if (
			reuseStage &&
			cachedStageMeta &&
			cachedStageMeta.path === trimmed &&
			cachedStageMeta.byteLength === bytes.byteLength &&
			buffers.stage
		) {
			return { buffer: buffers.stage, byteLength: bytes.byteLength };
		}
		// Avoid an extra full-file copy when `bytes` already owns its entire ArrayBuffer.
		const audioData =
			bytes.buffer instanceof ArrayBuffer &&
			bytes.byteOffset === 0 &&
			bytes.byteLength === bytes.buffer.byteLength
				? bytes.buffer
				: bytes.slice().buffer;
		const buffer = await audioCtx.decodeAudioData(audioData);
		return { buffer, byteLength: bytes.byteLength };
	}

	function unloadTracks(): void {
		loadSeq += 1;
		stopActiveNodes();
		buffers = {};
		cachedStageMeta = null;
		playing = false;
		positionSeconds = 0;
		durationSeconds = 0;
		activeTrack = "vocal";
		loopStartSeconds = null;
		loopEndSeconds = null;
		emitState();
	}

	return {
		async loadTracks(
			stage?: string | null,
			vocal?: string | null,
			backing?: string | null,
		): Promise<PlaybackState> {
			const seq = ++loadSeq;
			stopActiveNodes();
			playing = false;

			// Decode sequentially so browser JS + wasm32 peak transient memory stays 3x lower
			// than decoding stage, vocal, and backing concurrently.
			const stageRes = await decodeVirtualTrack(stage, true);
			if (seq !== loadSeq) return buildSnapshot();
			const vocalRes = await decodeVirtualTrack(vocal, false);
			if (seq !== loadSeq) return buildSnapshot();
			const backingRes = await decodeVirtualTrack(backing, false);
			if (seq !== loadSeq) {
				return buildSnapshot();
			}

			const nextBuffers: Partial<Record<TrackSlot, AudioBufferLike>> = {};
			if (stageRes) {
				nextBuffers.stage = stageRes.buffer;
				cachedStageMeta = {
					path: stage?.trim() ?? "",
					byteLength: stageRes.byteLength,
				};
			} else {
				cachedStageMeta = null;
			}
			if (vocalRes) nextBuffers.vocal = vocalRes.buffer;
			if (backingRes) nextBuffers.backing = backingRes.buffer;

			buffers = nextBuffers;
			durationSeconds = Math.max(
				0,
				buffers.stage?.duration ?? 0,
				buffers.vocal?.duration ?? 0,
				buffers.backing?.duration ?? 0,
			);

			if (buffers.vocal) {
				activeTrack = "vocal";
			} else if (buffers.stage) {
				activeTrack = "stage";
			} else if (buffers.backing) {
				activeTrack = "backing";
			} else {
				activeTrack = "vocal";
			}

			positionSeconds = 0;
			loopStartSeconds = null;
			loopEndSeconds = null;
			startedOffset = 0;
			emitState();
			return buildSnapshot();
		},

		setActiveTrack(track: TrackSlot): void {
			if (!buffers[track]) return;
			activeTrack = track;
			if (playing && activeNodes && ctx) {
				const now = ctx.currentTime;
				for (const slot of SLOT_ORDER) {
					const pair = activeNodes.tracks[slot];
					if (!pair) continue;
					const target = slot === track ? 1 : 0;
					const param = pair.gain.gain;
					if (
						typeof param.cancelScheduledValues === "function" &&
						typeof param.setValueAtTime === "function" &&
						typeof param.linearRampToValueAtTime === "function"
					) {
						param.cancelScheduledValues(now);
						param.setValueAtTime(param.value, now);
						param.linearRampToValueAtTime(target, now + CROSSFADE_SECONDS);
					} else {
						param.value = target;
					}
				}
			}
			emitState();
		},

		play(): void {
			if (availableTracks().length === 0 || durationSeconds <= 0) return;
			if (playing) return;
			let target = positionSeconds;
			if (!isLoopActive() && target >= durationSeconds - 0.01) {
				target = 0;
			}
			if (
				isLoopActive() &&
				loopStartSeconds !== null &&
				loopEndSeconds !== null &&
				(target < loopStartSeconds || target >= loopEndSeconds)
			) {
				target = loopStartSeconds;
			}
			if (startPlaybackAt(target)) {
				emitState();
			}
		},

		pause(): void {
			if (!playing) {
				emitState();
				return;
			}
			positionSeconds = computePositionAndHandleEnd();
			stopActiveNodes();
			playing = false;
			emitState();
		},

		toggle(): void {
			if (playing) {
				this.pause();
			} else {
				this.play();
			}
		},

		seek(seconds: number): void {
			const clamped = Math.max(0, Math.min(durationSeconds, seconds));
			positionSeconds = clamped;
			if (playing) {
				startPlaybackAt(clamped);
			}
			emitState();
		},

		setVolume(next: number): void {
			volume = Math.max(0, Math.min(1, next));
			if (activeNodes) {
				activeNodes.masterGain.gain.value = muted ? 0 : volume;
			}
			emitState();
		},

		setMuted(next: boolean): void {
			muted = next;
			if (activeNodes) {
				activeNodes.masterGain.gain.value = muted ? 0 : volume;
			}
			emitState();
		},

		setLoopRange(start?: number | null, end?: number | null): void {
			const hasValidRange =
				typeof start === "number" &&
				typeof end === "number" &&
				Number.isFinite(start) &&
				Number.isFinite(end) &&
				end > start;
			if (hasValidRange) {
				loopStartSeconds = Math.max(0, start);
				loopEndSeconds =
					durationSeconds > 0 ? Math.min(durationSeconds, end) : end;
			} else {
				loopStartSeconds = null;
				loopEndSeconds = null;
			}
			if (playing) {
				const current = computePositionAndHandleEnd();
				startPlaybackAt(current);
			}
			emitState();
		},

		unload(): void {
			unloadTracks();
		},

		state(): PlaybackState {
			const livePos = computePositionAndHandleEnd();
			positionSeconds = livePos;
			return buildSnapshot(livePos);
		},

		onStateChange(listener: (state: PlaybackState) => void): () => void {
			listeners.add(listener);
			return () => {
				listeners.delete(listener);
			};
		},

		dispose(): void {
			unloadTracks();
			listeners.clear();
			const existing = ctx;
			ctx = null;
			if (existing?.close) {
				try {
					void existing.close();
				} catch {
					// Ignore close errors.
				}
			}
		},
	};
}
