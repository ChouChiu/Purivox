import { expect, test } from "nsh/test";
import { encodeAudioBufferToWav } from "./webBridge";

function readAscii(bytes: Uint8Array, start: number, len: number): string {
	let out = "";
	for (let i = 0; i < len; i++) {
		out += String.fromCharCode(bytes[start + i]);
	}
	return out;
}

test("encodeAudioBufferToWav produces valid 16-bit PCM WAV header and samples", () => {
	const left = new Float32Array([0, 0.5, -0.5, 1.5]);
	const right = new Float32Array([0, -0.5, 0.5, -1.5]);
	const wav = encodeAudioBufferToWav([left, right], 48_000, 16);
	const view = new DataView(wav.buffer, wav.byteOffset, wav.byteLength);

	expect(readAscii(wav, 0, 4)).toBe("RIFF");
	expect(readAscii(wav, 8, 4)).toBe("WAVE");
	expect(readAscii(wav, 12, 4)).toBe("fmt ");
	expect(readAscii(wav, 36, 4)).toBe("data");
	expect(view.getUint16(20, true)).toBe(1);
	expect(view.getUint16(22, true)).toBe(2);
	expect(view.getUint32(24, true)).toBe(48_000);
	expect(view.getUint16(34, true)).toBe(16);
	expect(view.getUint32(40, true)).toBe(4 * 2 * 2);
	expect(wav.byteLength).toBe(44 + 16);

	expect(view.getInt16(44, true)).toBe(0);
	expect(view.getInt16(46, true)).toBe(0);
	expect(view.getInt16(48, true)).toBe(Math.round(0.5 * 32_767));
	expect(view.getInt16(50, true)).toBe(Math.round(-0.5 * 32_767));
	// Clamped extremes
	expect(view.getInt16(56, true)).toBe(32_767);
	expect(view.getInt16(58, true)).toBe(-32_767);
});

test("encodeAudioBufferToWav produces valid 24-bit PCM WAV header and samples", () => {
	const mono = new Float32Array([0, 0.25, -0.25, 1]);
	const wav = encodeAudioBufferToWav([mono], 44_100, 24);
	const view = new DataView(wav.buffer, wav.byteOffset, wav.byteLength);

	expect(readAscii(wav, 0, 4)).toBe("RIFF");
	expect(readAscii(wav, 8, 4)).toBe("WAVE");
	expect(view.getUint16(22, true)).toBe(1);
	expect(view.getUint32(24, true)).toBe(44_100);
	expect(view.getUint16(32, true)).toBe(3);
	expect(view.getUint16(34, true)).toBe(24);
	expect(view.getUint32(40, true)).toBe(4 * 3);
	expect(wav.byteLength).toBe(44 + 12);

	const readInt24 = (offset: number): number => {
		const u = wav[offset] | (wav[offset + 1] << 8) | (wav[offset + 2] << 16);
		return (u << 8) >> 8;
	};
	expect(readInt24(44)).toBe(0);
	expect(readInt24(47)).toBe(Math.round(0.25 * 8_388_607));
	expect(readInt24(50)).toBe(Math.round(-0.25 * 8_388_607));
	expect(readInt24(53)).toBe(8_388_607);
});
