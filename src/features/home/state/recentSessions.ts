import { platform, Storage, signal } from "nsh";

export interface RecentSession {
	id: string;
	stagePath: string;
	sourcePaths: string[];
	updatedAt: number;
}

const STORAGE_KEY = "purivox.recent_sessions.v1";
const MAX_RECENT_SESSIONS = 5;

const _sessions = signal<RecentSession[]>([]);
let _loaded = false;

function isValidSession(value: unknown): value is RecentSession {
	if (typeof value !== "object" || value === null) return false;
	const rec = value as Record<string, unknown>;
	return (
		typeof rec.id === "string" &&
		typeof rec.stagePath === "string" &&
		rec.stagePath.trim().length > 0 &&
		Array.isArray(rec.sourcePaths) &&
		rec.sourcePaths.every((item) => typeof item === "string") &&
		typeof rec.updatedAt === "number"
	);
}

function persistSessions(list: RecentSession[]): void {
	void Storage.setItem(STORAGE_KEY, JSON.stringify(list)).catch(() => {
		// Ignore storage quota or sandbox errors without disrupting the UI.
	});
}

/** Reactive list of the last 5 stage + sources sessions, newest first. */
export const recentSessions = (): RecentSession[] => _sessions();

/** Loads persisted recent sessions from NSH Storage (idempotent). */
export async function loadRecentSessions(): Promise<RecentSession[]> {
	if (platform.os === "web") return [];
	if (_loaded) return _sessions();
	_loaded = true;
	try {
		const raw = await Storage.getItem(STORAGE_KEY);
		if (!raw) return _sessions();
		const parsed: unknown = JSON.parse(raw);
		if (Array.isArray(parsed)) {
			const valid = parsed.filter(isValidSession).slice(0, MAX_RECENT_SESSIONS);
			_sessions.set(valid);
		}
	} catch {
		// Corrupted or unavailable storage falls back to empty list.
	}
	return _sessions();
}

/** Records (or promotes) a stage + sources session into the top 5 recent list. */
export function recordRecentSession(
	stagePath: string,
	sourcePaths: readonly string[],
): void {
	if (platform.os === "web") return;
	const cleanStage = stagePath.trim();
	if (!cleanStage) return;
	const cleanSources = Array.from(
		new Set(sourcePaths.map((p) => p.trim()).filter((p) => p.length > 0)),
	);
	const entry: RecentSession = {
		id: cleanStage,
		stagePath: cleanStage,
		sourcePaths: cleanSources,
		updatedAt: Date.now(),
	};
	const next = [
		entry,
		..._sessions().filter((s) => s.stagePath !== cleanStage),
	].slice(0, MAX_RECENT_SESSIONS);
	_sessions.set(next);
	persistSessions(next);
}

/** Removes a single session entry by ID. */
export function removeRecentSession(id: string): void {
	const next = _sessions().filter((s) => s.id !== id);
	_sessions.set(next);
	persistSessions(next);
}

/** Clears all persisted recent sessions (also used by tests). */
export async function clearRecentSessions(): Promise<void> {
	_loaded = false;
	_sessions.set([]);
	try {
		await Storage.removeItem(STORAGE_KEY);
	} catch {
		// Ignore removal errors in restricted environments.
	}
}
