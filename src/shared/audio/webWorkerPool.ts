import { platform } from "nsh";
import { purivoxNative } from "./nativeClient";
import type { WorkerBlockRequest } from "./types";

const WORKER_WASM_URL = "./purivox-dsp-worker.wasm";
const MAX_WEB_WORKERS = 8;

type WasmModuleLike = object;

interface WorkerLike {
	onmessage: ((ev: { data: WorkerReplyMessage }) => void) | null;
	onerror: ((ev: { message?: string }) => void) | null;
	postMessage(message: unknown, transfer?: ArrayBuffer[]): void;
	terminate(): void;
}

type WorkerReplyMessage =
	| { type: "ready" }
	| { type: "done"; id: number; buffer: ArrayBuffer }
	| { type: "error"; id: number; error: string };

interface WebWorkerGlobals {
	Worker?: new (url: string) => WorkerLike;
	navigator?: { hardwareConcurrency?: number };
	WebAssembly?: {
		compile(bytes: ArrayBuffer | Uint8Array): Promise<WasmModuleLike>;
		compileStreaming?: (
			source: Promise<Response> | Response,
		) => Promise<WasmModuleLike>;
	};
}

/**
 * Minimal self-contained Web Worker script that instantiates the pre-compiled
 * `purivox-dsp-worker.wasm` module once and runs `pw_cancel_block` on transferred
 * binary payloads (`PVB1` -> `PVR1`) without requiring SharedArrayBuffer or COOP/COEP.
 */
const WORKER_SCRIPT = `
let exp = null;
const decoder = new TextDecoder();

self.onmessage = async (ev) => {
	const msg = ev.data;
	if (!msg) return;
	if (msg.type === "init") {
		try {
			const inst = await WebAssembly.instantiate(msg.module, {});
			exp = inst.exports;
			self.postMessage({ type: "ready" });
		} catch (err) {
			self.postMessage({ type: "error", id: 0, error: String(err) });
		}
		return;
	}
	if (msg.type === "run") {
		const id = msg.id;
		if (!exp) {
			self.postMessage({ type: "error", id, error: "worker wasm not initialized" });
			return;
		}
		let ptr = 0;
		let len = 0;
		try {
			const req = new Uint8Array(msg.payload);
			len = req.byteLength;
			ptr = exp.pw_alloc(len);
			if (!ptr && len > 0) {
				throw new Error("worker wasm allocation failed");
			}
			new Uint8Array(exp.memory.buffer, ptr, len).set(req);
			const rc = exp.pw_cancel_block(ptr, len);
			exp.pw_dealloc(ptr, len);
			ptr = 0;
			if (rc === 0) {
				const resPtr = exp.pw_result_ptr();
				const resLen = exp.pw_result_len();
				const out = new Uint8Array(resLen);
				out.set(new Uint8Array(exp.memory.buffer, resPtr, resLen));
				self.postMessage({ type: "done", id, buffer: out.buffer }, [out.buffer]);
			} else {
				const errPtr = exp.pw_error_ptr();
				const errLen = exp.pw_error_len();
				const errText = errLen > 0
					? decoder.decode(new Uint8Array(exp.memory.buffer, errPtr, errLen))
					: "worker block failed (" + rc + ")";
				self.postMessage({ type: "error", id, error: errText });
			}
		} catch (err) {
			if (ptr) {
				try { exp.pw_dealloc(ptr, len); } catch {}
			}
			self.postMessage({ type: "error", id, error: String(err) });
		}
	}
};
`;

interface PoolSlot {
	worker: WorkerLike;
	activeJobId: number | null;
}

let poolInitPromise: Promise<boolean> | null = null;
let poolActive = false;
let poolSlots: PoolSlot[] = [];
let workerBlobUrl: string | null = null;
const pendingQueue: WorkerBlockRequest[] = [];

function pumpQueue(): void {
	if (pendingQueue.length === 0) return;
	for (const slot of poolSlots) {
		if (slot.activeJobId !== null) continue;
		const next = pendingQueue.shift();
		if (!next) break;
		slot.activeJobId = next.id;
		const payload = next.payload;
		const buf =
			payload.buffer instanceof ArrayBuffer &&
			payload.byteOffset === 0 &&
			payload.byteLength === payload.buffer.byteLength
				? payload.buffer
				: payload.slice().buffer;
		slot.worker.postMessage({ type: "run", id: next.id, payload: buf }, [buf]);
	}
}

function dispatchToPool(req: WorkerBlockRequest): void {
	if (!poolActive || poolSlots.length === 0) {
		purivoxNative.failWebWorkerBlock?.(req.id, "web worker pool unavailable");
		return;
	}
	pendingQueue.push(req);
	pumpQueue();
}

function spawnWorker(
	WorkerCtor: new (url: string) => WorkerLike,
	scriptUrl: string,
	module: WasmModuleLike,
): Promise<PoolSlot> {
	return new Promise((resolve, reject) => {
		const worker = new WorkerCtor(scriptUrl);
		const slot: PoolSlot = { worker, activeJobId: null };
		let settled = false;

		worker.onmessage = (ev) => {
			const msg = ev.data;
			if (!msg) return;
			if (msg.type === "ready" && !settled) {
				settled = true;
				resolve(slot);
				return;
			}
			if (msg.type === "done") {
				slot.activeJobId = null;
				purivoxNative.completeWebWorkerBlock?.(
					msg.id,
					new Uint8Array(msg.buffer),
				);
				pumpQueue();
				return;
			}
			if (msg.type === "error") {
				if (!settled) {
					settled = true;
					reject(new Error(msg.error));
					return;
				}
				slot.activeJobId = null;
				if (msg.id > 0) {
					purivoxNative.failWebWorkerBlock?.(msg.id, msg.error);
				}
				pumpQueue();
			}
		};

		worker.onerror = (ev) => {
			const message = ev?.message || "web worker runtime error";
			if (!settled) {
				settled = true;
				reject(new Error(message));
				return;
			}
			const failedId = slot.activeJobId;
			slot.activeJobId = null;
			if (failedId !== null) {
				purivoxNative.failWebWorkerBlock?.(failedId, message);
			}
			pumpQueue();
		};

		worker.postMessage({ type: "init", module });
	});
}

async function initPool(): Promise<boolean> {
	if (platform.os !== "web") return false;
	if (
		!purivoxNative.setWebWorkerPool ||
		!purivoxNative.completeWebWorkerBlock ||
		!purivoxNative.failWebWorkerBlock
	) {
		return false;
	}
	const g = globalThis as unknown as WebWorkerGlobals;
	const WorkerCtor = g.Worker;
	const wasmApi = g.WebAssembly;
	if (typeof WorkerCtor !== "function" || !wasmApi) {
		return false;
	}
	const cores = Math.max(
		1,
		Math.min(
			Math.floor(g.navigator?.hardwareConcurrency ?? 4),
			MAX_WEB_WORKERS,
		),
	);
	if (cores <= 1) return false;

	try {
		const resp = await fetch(WORKER_WASM_URL);
		if (!resp.ok) return false;
		let module: WasmModuleLike;
		if (typeof wasmApi.compileStreaming === "function") {
			try {
				module = await wasmApi.compileStreaming(resp.clone());
			} catch {
				module = await wasmApi.compile(await resp.arrayBuffer());
			}
		} else {
			module = await wasmApi.compile(await resp.arrayBuffer());
		}

		const blob = new Blob([WORKER_SCRIPT], {
			type: "application/javascript",
		});
		const scriptUrl = URL.createObjectURL(blob);
		workerBlobUrl = scriptUrl;

		const slots = await Promise.all(
			Array.from({ length: cores }, () =>
				spawnWorker(WorkerCtor, scriptUrl, module),
			),
		);
		poolSlots = slots;
		poolActive = true;
		purivoxNative.setWebWorkerPool(slots.length, dispatchToPool);
		return true;
	} catch {
		disposeWebWorkerPool();
		return false;
	}
}

/** Lazily initializes the browser Web Worker pool for multi-core WASM DSP cancellation. */
export function ensureWebWorkerPoolReady(): Promise<boolean> {
	if (poolActive) return Promise.resolve(true);
	if (!poolInitPromise) {
		poolInitPromise = initPool();
	}
	return poolInitPromise;
}

/** Terminates all DSP Web Workers and falls back to single-threaded execution. */
export function disposeWebWorkerPool(): void {
	poolActive = false;
	poolInitPromise = null;
	pendingQueue.length = 0;
	for (const slot of poolSlots) {
		try {
			slot.worker.terminate();
		} catch {
			// Ignore worker termination errors.
		}
	}
	poolSlots = [];
	if (workerBlobUrl) {
		try {
			URL.revokeObjectURL(workerBlobUrl);
		} catch {
			// Ignore URL revocation errors.
		}
		workerBlobUrl = null;
	}
	try {
		purivoxNative.clearWebWorkerPool?.();
	} catch {
		// Ignore when running against test adapters.
	}
}
