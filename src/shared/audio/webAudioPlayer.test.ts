import { expect, test } from "nsh/test";
import { setNativeAdapter } from "./nativeClient";
import { createWebAudioPlayer } from "./webAudioPlayer";
import { encodeAudioBufferToWav } from "./webBridge";

interface FakeParam {
	value: number;
	ramps: Array<{ target: number; endTime: number }>;
	cancelScheduledValues(t: number): void;
	setValueAtTime(v: number, t: number): void;
	linearRampToValueAtTime(v: number, t: number): void;
}

interface FakeGain {
	gain: FakeParam;
	connectedTo: unknown[];
	disconnected: boolean;
	connect(dest: unknown): void;
	disconnect(): void;
}

interface FakeSource {
	buffer: { duration: number } | null;
	loop: boolean;
	loopStart: number;
	loopEnd: number;
	startedWith: { when: number; offset: number } | null;
	stopped: boolean;
	connect(dest: unknown): void;
	disconnect(): void;
	start(when?: number, offset?: number): void;
	stop(): void;
}

function makeFakeParam(initial: number): FakeParam {
	const param: FakeParam = {
		value: initial,
		ramps: [],
		cancelScheduledValues() {},
		setValueAtTime(v: number) {
			param.value = v;
		},
		linearRampToValueAtTime(target: number, endTime: number) {
			param.ramps.push({ target, endTime });
			param.value = target;
		},
	};
	return param;
}

test("webAudioPlayer handles loadTracks, play, seek, A/B crossfade, loop, volume, mute, unload, and dispose", async () => {
	const g = globalThis as unknown as { AudioContext?: unknown };
	const previousAudioContext = g.AudioContext;

	let now = 0;
	let closed = false;
	const createdGains: FakeGain[] = [];
	const createdSources: FakeSource[] = [];

	class FakeAudioContext {
		get currentTime() {
			return now;
		}
		destination = { kind: "destination" };
		resume() {
			return Promise.resolve();
		}
		close() {
			closed = true;
			return Promise.resolve();
		}
		decodeAudioData(buf: ArrayBuffer) {
			const marker = new Uint8Array(buf)[0] ?? 1;
			return Promise.resolve({
				duration: marker * 10,
				numberOfChannels: 2,
				sampleRate: 48_000,
				length: marker * 480_000,
			});
		}
		createGain(): FakeGain {
			const gain: FakeGain = {
				gain: makeFakeParam(1),
				connectedTo: [],
				disconnected: false,
				connect(dest: unknown) {
					gain.connectedTo.push(dest);
				},
				disconnect() {
					gain.disconnected = true;
				},
			};
			createdGains.push(gain);
			return gain;
		}
		createBufferSource(): FakeSource {
			const src: FakeSource = {
				buffer: null,
				loop: false,
				loopStart: 0,
				loopEnd: 0,
				startedWith: null,
				stopped: false,
				connect() {},
				disconnect() {},
				start(when = 0, offset = 0) {
					src.startedWith = { when, offset };
				},
				stop() {
					src.stopped = true;
				},
			};
			createdSources.push(src);
			return src;
		}
	}

	g.AudioContext = FakeAudioContext;
	setNativeAdapter({
		purivox: {
			readVirtualFile(path: string): Uint8Array {
				if (path === "stage.wav") return new Uint8Array([3]);
				if (path === "vocal.wav") return new Uint8Array([3]);
				throw new Error(`missing: ${path}`);
			},
		},
	});

	const player = createWebAudioPlayer();
	try {
		const loaded = await player.loadTracks("stage.wav", "vocal.wav", null);
		expect(loaded.loaded).toBe(true);
		expect(loaded.availableTracks).toEqual(["stage", "vocal"]);
		expect(loaded.activeTrack).toBe("vocal");
		expect(loaded.durationSeconds).toBe(30);

		player.setVolume(0.5);
		player.play();
		expect(player.state().playing).toBe(true);
		expect(createdSources.length).toBe(2);
		expect(createdGains[0].gain.value).toBe(0.5); // master
		expect(createdGains[1].gain.value).toBe(0); // stage muted initially
		expect(createdGains[2].gain.value).toBe(1); // vocal active initially

		// Switch active track with crossfade ramp
		player.setActiveTrack("stage");
		expect(player.state().activeTrack).toBe("stage");
		expect(createdGains[1].gain.value).toBe(1);
		expect(createdGains[2].gain.value).toBe(0);
		expect(createdGains[1].gain.ramps.length).toBe(1);

		// Advance clock and pause
		now = 5;
		player.pause();
		expect(player.state().playing).toBe(false);
		expect(player.state().positionSeconds).toBe(5);
		expect(createdSources[0].stopped).toBe(true);

		// Mute + seek while playing
		player.setMuted(true);
		player.play();
		expect(createdGains[3].gain.value).toBe(0);
		player.seek(12);
		expect(player.state().positionSeconds).toBe(12);

		// Enable A/B loop while playing
		player.setLoopRange?.(2, 8);
		const loopState = player.state();
		expect(loopState.loopStartSeconds).toBe(2);
		expect(loopState.loopEndSeconds).toBe(8);
		const lastSource = createdSources[createdSources.length - 1];
		expect(lastSource.loop).toBe(true);
		expect(lastSource.loopStart).toBe(2);
		expect(lastSource.loopEnd).toBe(8);

		// Unload & dispose
		player.unload?.();
		expect(player.state().loaded).toBe(false);
		expect(player.state().durationSeconds).toBe(0);
		player.dispose();
		expect(closed).toBe(true);
	} finally {
		setNativeAdapter(null);
		if (previousAudioContext === undefined) {
			delete g.AudioContext;
		} else {
			g.AudioContext = previousAudioContext;
		}
	}
});

test("webAudioPlayer streams PCM WAV via chunked VFS without full-file readVirtualFile or decodeAudioData", async () => {
	const g = globalThis as unknown as { AudioContext?: unknown };
	const previousAudioContext = g.AudioContext;

	const left = new Float32Array([0, 0.5, -0.5, 0.25]);
	const right = new Float32Array([0, -0.25, 0.75, -0.5]);
	const wav24 = encodeAudioBufferToWav([left, right], 48_000, 24);
	let fullReads = 0;
	let decodeCalls = 0;
	let chunkReads = 0;

	class ChunkAudioContext {
		currentTime = 0;
		destination = { kind: "destination" };
		resume() {
			return Promise.resolve();
		}
		close() {
			return Promise.resolve();
		}
		decodeAudioData() {
			decodeCalls += 1;
			throw new Error("should not call decodeAudioData for standard PCM WAV");
		}
		createBuffer(channels: number, length: number, sampleRate: number) {
			const data = Array.from(
				{ length: channels },
				() => new Float32Array(length),
			);
			return {
				duration: length / sampleRate,
				numberOfChannels: channels,
				sampleRate,
				length,
				getChannelData(c: number) {
					return data[c];
				},
			};
		}
		createGain() {
			return {
				gain: makeFakeParam(1),
				connect() {},
				disconnect() {},
			};
		}
		createBufferSource() {
			return {
				buffer: null,
				loop: false,
				loopStart: 0,
				loopEnd: 0,
				connect() {},
				disconnect() {},
				start() {},
				stop() {},
			};
		}
	}

	g.AudioContext = ChunkAudioContext;
	setNativeAdapter({
		purivox: {
			virtualFileSize(path: string): number | null {
				return path === "stage.wav" || path === "vocal.wav"
					? wav24.byteLength
					: null;
			},
			readVirtualFileChunk(
				_path: string,
				offset: number,
				length: number,
			): Uint8Array {
				chunkReads += 1;
				return wav24.subarray(
					offset,
					Math.min(wav24.byteLength, offset + length),
				);
			},
			readVirtualFile(): Uint8Array {
				fullReads += 1;
				return wav24;
			},
		},
	});

	const player = createWebAudioPlayer();
	try {
		const first = await player.loadTracks("stage.wav", null, null);
		expect(first.loaded).toBe(true);
		expect(first.availableTracks).toEqual(["stage"]);
		expect(fullReads).toBe(0);
		expect(decodeCalls).toBe(0);
		const readsAfterStage = chunkReads;
		expect(readsAfterStage).toBeGreaterThan(0);

		// Reloading with the same stage + new vocal must reuse stage with zero stage reads.
		const second = await player.loadTracks("stage.wav", "vocal.wav", null);
		expect(second.availableTracks).toEqual(["stage", "vocal"]);
		expect(fullReads).toBe(0);
		expect(decodeCalls).toBe(0);
		expect(chunkReads).toBe(readsAfterStage * 2);
	} finally {
		player.dispose();
		setNativeAdapter(null);
		if (previousAudioContext === undefined) {
			delete g.AudioContext;
		} else {
			g.AudioContext = previousAudioContext;
		}
	}
});
