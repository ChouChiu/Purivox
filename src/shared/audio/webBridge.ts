import { basename } from "../format";
import { purivoxNative } from "./nativeClient";
import type { WaveformPeaks } from "./types";

export interface DecodedAudioBufferLike {
	readonly duration: number;
	readonly numberOfChannels: number;
	readonly sampleRate: number;
	readonly length: number;
	getChannelData(channel: number): Float32Array;
}

const decodedBufferCache = new Map<string, DecodedAudioBufferLike>();

/** Returns a cached Web Audio `AudioBuffer` decoded during Web file registration, if any. */
export function getCachedWebAudioBuffer(
	path: string,
): DecodedAudioBufferLike | null {
	return decodedBufferCache.get(path) ?? null;
}

/** Computes a downsampled min/max/RMS waveform directly from a cached Web Audio buffer in JS,
 * avoiding a redundant full-file Symphonia decode on wasm32. */
export function computeWaveformFromCachedWebBuffer(
	path: string,
	buckets: number,
): WaveformPeaks | null {
	const buf = decodedBufferCache.get(path);
	if (
		!buf ||
		buf.length <= 0 ||
		buf.sampleRate <= 0 ||
		buf.numberOfChannels <= 0
	) {
		return null;
	}
	const count = Math.max(1, Math.min(buckets, buf.length));
	const channels: Float32Array[] = [];
	for (let c = 0; c < buf.numberOfChannels; c++) {
		channels.push(buf.getChannelData(c));
	}
	const mins = new Array<number>(count);
	const maxs = new Array<number>(count);
	const rms = new Array<number>(count);
	const totalFrames = buf.length;
	const numCh = channels.length;

	for (let i = 0; i < count; i++) {
		const start = Math.floor((i * totalFrames) / count);
		const end = Math.min(
			totalFrames,
			Math.max(start + 1, Math.floor(((i + 1) * totalFrames) / count)),
		);
		let mn = 0;
		let mx = 0;
		let sqSum = 0;
		const span = end - start;
		// Stride inside very large buckets (>4096 frames) so waveform extraction stays <3ms.
		const stride = span > 4096 ? Math.floor(span / 2048) : 1;
		let samples = 0;
		for (let f = start; f < end; f += stride) {
			let sum = 0;
			for (let c = 0; c < numCh; c++) {
				sum += channels[c][f];
			}
			const v = sum / numCh;
			if (v < mn) mn = v;
			if (v > mx) mx = v;
			sqSum += v * v;
			samples += 1;
		}
		mins[i] = mn;
		maxs[i] = mx;
		rms[i] = samples > 0 ? Math.sqrt(sqSum / samples) : 0;
	}

	return {
		buckets: count,
		durationSeconds: buf.duration,
		mins,
		maxs,
		rms,
	};
}

interface AudioContextLike {
	decodeAudioData(audioData: ArrayBuffer): Promise<DecodedAudioBufferLike>;
	close?: () => Promise<void> | void;
}

type AudioContextConstructor = new () => AudioContextLike;

interface AnchorElementLike {
	href: string;
	download: string;
	style?: { display?: string };
	click(): void;
	remove?: () => void;
}

interface DocumentLike {
	createElement(tag: string): AnchorElementLike;
	body?: { appendChild?: (node: AnchorElementLike) => void };
}

interface WebGlobal {
	AudioContext?: AudioContextConstructor;
	webkitAudioContext?: AudioContextConstructor;
	document?: DocumentLike;
}

const LONG_AUDIO_16BIT_SECONDS = 600;

/**
 * Encodes planar float32 channel buffers into a standard RIFF PCM WAV byte array.
 * Uses 24-bit PCM by default and drops to 16-bit for long (>10 min) tracks to stay
 * within browser wasm32 linear memory budgets.
 */
export function encodeAudioBufferToWav(
	channels: readonly Float32Array[],
	sampleRate: number,
	bitDepth?: 16 | 24,
): Uint8Array {
	const numChannels = channels.length;
	const frames = numChannels > 0 ? channels[0].length : 0;
	if (numChannels === 0 || frames === 0 || sampleRate <= 0) {
		throw new Error("cannot encode empty audio buffer to WAV");
	}
	const durationSec = frames / sampleRate;
	const bits: 16 | 24 =
		bitDepth ?? (durationSec > LONG_AUDIO_16BIT_SECONDS ? 16 : 24);
	const bytesPerSample = bits / 8;
	const blockAlign = numChannels * bytesPerSample;
	const byteRate = sampleRate * blockAlign;
	const dataBytes = frames * blockAlign;
	const totalBytes = 44 + dataBytes;

	const out = new Uint8Array(totalBytes);
	const view = new DataView(out.buffer);

	// RIFF chunk header
	out[0] = 0x52; // 'R'
	out[1] = 0x49; // 'I'
	out[2] = 0x46; // 'F'
	out[3] = 0x46; // 'F'
	view.setUint32(4, 36 + dataBytes, true);
	out[8] = 0x57; // 'W'
	out[9] = 0x41; // 'A'
	out[10] = 0x56; // 'V'
	out[11] = 0x45; // 'E'

	// fmt sub-chunk
	out[12] = 0x66; // 'f'
	out[13] = 0x6d; // 'm'
	out[14] = 0x74; // 't'
	out[15] = 0x20; // ' '
	view.setUint32(16, 16, true);
	view.setUint16(20, 1, true); // PCM
	view.setUint16(22, numChannels, true);
	view.setUint32(24, sampleRate, true);
	view.setUint32(28, byteRate, true);
	view.setUint16(32, blockAlign, true);
	view.setUint16(34, bits, true);

	// data sub-chunk
	out[36] = 0x64; // 'd'
	out[37] = 0x61; // 'a'
	out[38] = 0x74; // 't'
	out[39] = 0x61; // 'a'
	view.setUint32(40, dataBytes, true);

	let offset = 44;
	if (bits === 16) {
		if (numChannels === 2) {
			const ch0 = channels[0];
			const ch1 = channels[1];
			for (let i = 0; i < frames; i++) {
				const s0 = ch0[i];
				const c0 = s0 >= -1 && s0 <= 1 ? s0 : s0 > 1 ? 1 : s0 < -1 ? -1 : 0;
				const q0 = Math.round(c0 * 32_767);
				out[offset] = q0 & 0xff;
				out[offset + 1] = (q0 >> 8) & 0xff;
				const s1 = ch1[i];
				const c1 = s1 >= -1 && s1 <= 1 ? s1 : s1 > 1 ? 1 : s1 < -1 ? -1 : 0;
				const q1 = Math.round(c1 * 32_767);
				out[offset + 2] = q1 & 0xff;
				out[offset + 3] = (q1 >> 8) & 0xff;
				offset += 4;
			}
		} else if (numChannels === 1) {
			const ch0 = channels[0];
			for (let i = 0; i < frames; i++) {
				const s0 = ch0[i];
				const c0 = s0 >= -1 && s0 <= 1 ? s0 : s0 > 1 ? 1 : s0 < -1 ? -1 : 0;
				const q0 = Math.round(c0 * 32_767);
				out[offset] = q0 & 0xff;
				out[offset + 1] = (q0 >> 8) & 0xff;
				offset += 2;
			}
		} else {
			for (let i = 0; i < frames; i++) {
				for (let c = 0; c < numChannels; c++) {
					const raw = channels[c][i];
					const clamped =
						raw >= -1 && raw <= 1 ? raw : raw > 1 ? 1 : raw < -1 ? -1 : 0;
					const q = Math.round(clamped * 32_767);
					out[offset] = q & 0xff;
					out[offset + 1] = (q >> 8) & 0xff;
					offset += 2;
				}
			}
		}
	} else if (numChannels === 2) {
		const ch0 = channels[0];
		const ch1 = channels[1];
		for (let i = 0; i < frames; i++) {
			const s0 = ch0[i];
			const c0 = s0 >= -1 && s0 <= 1 ? s0 : s0 > 1 ? 1 : s0 < -1 ? -1 : 0;
			const q0 = Math.round(c0 * 8_388_607);
			out[offset] = q0 & 0xff;
			out[offset + 1] = (q0 >> 8) & 0xff;
			out[offset + 2] = (q0 >> 16) & 0xff;
			const s1 = ch1[i];
			const c1 = s1 >= -1 && s1 <= 1 ? s1 : s1 > 1 ? 1 : s1 < -1 ? -1 : 0;
			const q1 = Math.round(c1 * 8_388_607);
			out[offset + 3] = q1 & 0xff;
			out[offset + 4] = (q1 >> 8) & 0xff;
			out[offset + 5] = (q1 >> 16) & 0xff;
			offset += 6;
		}
	} else if (numChannels === 1) {
		const ch0 = channels[0];
		for (let i = 0; i < frames; i++) {
			const s0 = ch0[i];
			const c0 = s0 >= -1 && s0 <= 1 ? s0 : s0 > 1 ? 1 : s0 < -1 ? -1 : 0;
			const q0 = Math.round(c0 * 8_388_607);
			out[offset] = q0 & 0xff;
			out[offset + 1] = (q0 >> 8) & 0xff;
			out[offset + 2] = (q0 >> 16) & 0xff;
			offset += 3;
		}
	} else {
		for (let i = 0; i < frames; i++) {
			for (let c = 0; c < numChannels; c++) {
				const raw = channels[c][i];
				const clamped =
					raw >= -1 && raw <= 1 ? raw : raw > 1 ? 1 : raw < -1 ? -1 : 0;
				const q = Math.round(clamped * 8_388_607);
				out[offset] = q & 0xff;
				out[offset + 1] = (q >> 8) & 0xff;
				out[offset + 2] = (q >> 16) & 0xff;
				offset += 3;
			}
		}
	}

	return out;
}

async function readPickedFileBytes(file: File): Promise<Uint8Array> {
	if (typeof file.bytes === "function") {
		return await file.bytes();
	}
	return new Uint8Array(await file.arrayBuffer());
}

async function decodeWithWebAudioToWav(
	rawBytes: Uint8Array,
	retainDecoded: boolean,
): Promise<{
	wavBytes: Uint8Array;
	decoded: DecodedAudioBufferLike | null;
} | null> {
	const webGlobal = globalThis as unknown as WebGlobal;
	const AudioCtx = webGlobal.AudioContext ?? webGlobal.webkitAudioContext;
	if (!AudioCtx) return null;

	const ctx = new AudioCtx();
	try {
		// Copy slice because decodeAudioData detaches the passed ArrayBuffer.
		const copy = rawBytes.slice().buffer;
		const decoded = await ctx.decodeAudioData(copy);
		const channelCount = decoded.numberOfChannels;
		if (channelCount <= 0 || decoded.length <= 0 || decoded.sampleRate <= 0) {
			return null;
		}
		const channels: Float32Array[] = [];
		for (let c = 0; c < channelCount; c++) {
			channels.push(decoded.getChannelData(c));
		}
		// Lossy browser-decoded fallbacks (e.g. WebM/Opus) use 16-bit PCM WAV
		// to cut VFS memory by 33% with 96 dB dynamic range.
		return {
			wavBytes: encodeAudioBufferToWav(channels, decoded.sampleRate, 16),
			decoded: retainDecoded ? decoded : null,
		};
	} catch {
		return null;
	} finally {
		try {
			await ctx.close?.();
		} catch {
			// Ignore close errors across browser implementations.
		}
	}
}

/**
 * Registers a browser-picked File into the Rust DSP virtual file store.
 * Falls back to Web Audio API decoding (re-encoding as 16-bit PCM WAV) when Symphonia
 * cannot natively probe formats such as WebM/Opus on wasm32.
 */
export async function registerPickedWebFile(
	entry: {
		name: string;
		relativePath?: string;
		file?: File | null;
		status?: string;
	},
	options?: { cacheForPlayback?: boolean },
): Promise<string | null> {
	if (!entry.file || entry.status === "tooLarge") {
		return null;
	}
	const virtualPath = entry.relativePath?.trim() || entry.name.trim();
	if (!virtualPath) {
		return null;
	}
	const cacheForPlayback = options?.cacheForPlayback ?? false;

	const rawBytes = await readPickedFileBytes(entry.file);
	decodedBufferCache.delete(virtualPath);
	purivoxNative.registerVirtualFile?.(virtualPath, rawBytes);

	try {
		const probe = await purivoxNative.probeAudio(virtualPath);
		if (!probe.supported) {
			const fallback = await decodeWithWebAudioToWav(
				rawBytes,
				cacheForPlayback,
			);
			if (fallback) {
				if (cacheForPlayback && fallback.decoded) {
					decodedBufferCache.set(virtualPath, fallback.decoded);
				}
				purivoxNative.registerVirtualFile?.(virtualPath, fallback.wavBytes);
			}
		}
	} catch {
		const fallback = await decodeWithWebAudioToWav(rawBytes, cacheForPlayback);
		if (fallback) {
			if (cacheForPlayback && fallback.decoded) {
				decodedBufferCache.set(virtualPath, fallback.decoded);
			}
			purivoxNative.registerVirtualFile?.(virtualPath, fallback.wavBytes);
		}
	}

	return virtualPath;
}

const VFS_STREAM_CHUNK_BYTES = 4 * 1024 * 1024;

/** Triggers a browser download for a WAV output stored in the virtual file store. */
export function downloadWebVirtualFile(path: string): boolean {
	try {
		const webGlobal = globalThis as unknown as WebGlobal;
		const doc = webGlobal.document;
		if (!doc) return false;

		const parts: BlobPart[] = [];
		const totalSize = purivoxNative.virtualFileSize?.(path);
		if (
			typeof totalSize === "number" &&
			totalSize > 0 &&
			purivoxNative.readVirtualFileChunk
		) {
			for (
				let offset = 0;
				offset < totalSize;
				offset += VFS_STREAM_CHUNK_BYTES
			) {
				const chunkLen = Math.min(VFS_STREAM_CHUNK_BYTES, totalSize - offset);
				const chunk = purivoxNative.readVirtualFileChunk(
					path,
					offset,
					chunkLen,
				);
				if (chunk.byteLength === 0) break;
				parts.push(
					chunk.buffer instanceof ArrayBuffer
						? new Uint8Array(chunk.buffer, chunk.byteOffset, chunk.byteLength)
						: new Uint8Array(chunk),
				);
			}
		} else {
			const bytes = purivoxNative.readVirtualFile?.(path);
			if (!bytes || bytes.byteLength === 0) return false;
			parts.push(
				bytes.buffer instanceof ArrayBuffer
					? new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength)
					: new Uint8Array(bytes),
			);
		}
		if (parts.length === 0) return false;

		const blob = new Blob(parts, { type: "audio/wav" });
		const url = URL.createObjectURL(blob);
		const anchor = doc.createElement("a");
		anchor.href = url;
		anchor.download = basename(path) || "output.wav";
		if (anchor.style) {
			anchor.style.display = "none";
		}
		doc.body?.appendChild?.(anchor);
		anchor.click();
		anchor.remove?.();
		setTimeout(() => {
			URL.revokeObjectURL(url);
		}, 10_000);
		return true;
	} catch {
		return false;
	}
}

/** Releases an entry from the Rust DSP virtual file store and cached Web Audio buffer. */
export function releaseWebVirtualFile(path: string): void {
	if (!path) return;
	decodedBufferCache.delete(path);
	try {
		purivoxNative.removeVirtualFile?.(path);
	} catch {
		// Ignore when running against test adapters without VFS support.
	}
}
