import type { OutputTracks } from "./audio/types";

/** Formats seconds as `MM:SS` or `MM:SS.mmm` (zero-padded for tabular display). */
export function formatClock(seconds: number, millis = false): string {
	const safe = Number.isFinite(seconds) && seconds > 0 ? seconds : 0;
	if (millis) {
		const totalMs = Math.round(safe * 1000);
		const ms = totalMs % 1000;
		const totalSec = Math.floor(totalMs / 1000);
		const sec = totalSec % 60;
		const min = Math.floor(totalSec / 60);
		return `${String(min).padStart(2, "0")}:${String(sec).padStart(2, "0")}.${String(ms).padStart(3, "0")}`;
	}
	const totalSec = Math.floor(safe);
	const sec = totalSec % 60;
	const min = Math.floor(totalSec / 60);
	return `${String(min).padStart(2, "0")}:${String(sec).padStart(2, "0")}`;
}

/**
 * Parses a clock string (`MM:SS`, `MM:SS.mmm`, `HH:MM:SS.mmm`, or raw seconds)
 * into non-negative seconds, or returns `null` if invalid.
 */
export function parseClock(text: string): number | null {
	const trimmed = text.trim();
	if (!trimmed) return null;

	const parts = trimmed.split(":");
	if (parts.length === 1) {
		if (!/^\d+(?:\.\d+)?$/.test(parts[0])) return null;
		const val = Number(parts[0]);
		return Number.isFinite(val) && val >= 0 ? val : null;
	}

	if (parts.length === 2) {
		const [minPart, secPart] = parts;
		if (!/^\d+$/.test(minPart) || !/^\d+(?:\.\d+)?$/.test(secPart)) return null;
		const minutes = Number(minPart);
		const seconds = Number(secPart);
		if (
			!Number.isFinite(minutes) ||
			!Number.isFinite(seconds) ||
			seconds >= 60
		) {
			return null;
		}
		return minutes * 60 + seconds;
	}

	if (parts.length === 3) {
		const [hourPart, minPart, secPart] = parts;
		if (
			!/^\d+$/.test(hourPart) ||
			!/^\d+$/.test(minPart) ||
			!/^\d+(?:\.\d+)?$/.test(secPart)
		) {
			return null;
		}
		const hours = Number(hourPart);
		const minutes = Number(minPart);
		const seconds = Number(secPart);
		if (
			!Number.isFinite(hours) ||
			!Number.isFinite(minutes) ||
			!Number.isFinite(seconds) ||
			minutes >= 60 ||
			seconds >= 60
		) {
			return null;
		}
		return hours * 3600 + minutes * 60 + seconds;
	}

	return null;
}

/**
 * Parses a time range such as `01:12.500 - 04:30.000` into `[start, end]`.
 * Requires `0 <= start < end`.
 */
export function parseRange(text: string): [number, number] | null {
	const parts = text.split(/\s*[-–—]\s*/);
	if (parts.length !== 2) return null;
	const start = parseClock(parts[0]);
	const end = parseClock(parts[1]);
	if (start === null || end === null || end <= start) return null;
	return [start, end];
}

/** Formats a `[start, end]` range in millisecond clock format. */
export function formatRange(start: number, end: number): string {
	return `${formatClock(start, true)} - ${formatClock(end, true)}`;
}

/** Formats a dBFS level, returning `-∞ dBFS` for silence or non-finite values. */
export function formatDb(dbfs: number | null | undefined): string {
	if (dbfs === null || dbfs === undefined || !Number.isFinite(dbfs)) {
		return "-∞ dBFS";
	}
	return `${dbfs.toFixed(1)} dBFS`;
}

/** Formats a byte count into human-readable units. */
export function formatBytes(bytes: number): string {
	if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
	const units = ["B", "KB", "MB", "GB", "TB"];
	let value = bytes;
	let unitIndex = 0;
	while (value >= 1024 && unitIndex < units.length - 1) {
		value /= 1024;
		unitIndex += 1;
	}
	const precision = unitIndex === 0 ? 0 : value >= 100 ? 0 : 1;
	return `${value.toFixed(precision)} ${units[unitIndex]}`;
}

/** Formats a sample rate in Hz (e.g. `48000` -> `48 kHz`, `44100` -> `44.1 kHz`). */
export function formatSampleRate(hz: number): string {
	if (!Number.isFinite(hz) || hz <= 0) return "—";
	if (hz < 1000) return `${Math.round(hz)} Hz`;
	const khz = hz / 1000;
	const rounded = Math.round(khz * 10) / 10;
	const formatted = Number.isInteger(rounded)
		? String(rounded)
		: rounded.toFixed(1);
	return `${formatted} kHz`;
}

/** Formats a playback/tempo ratio (returns `—` when effectively 1.0x). */
export function formatSpeed(speed: number): string {
	if (!Number.isFinite(speed) || Math.abs(speed - 1) < 1e-4) return "—";
	return `${speed.toFixed(3)}×`;
}

/** Returns the trailing filename of a POSIX or Windows path. */
export function basename(filePath: string): string {
	const trimmed = filePath.replace(/[\\/]+$/, "");
	if (!trimmed) return filePath;
	const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
	return idx >= 0 ? trimmed.slice(idx + 1) : trimmed;
}

/** Strips the file extension from a path while preserving directory separators. */
function stripExtension(filePath: string): string {
	const slash = Math.max(filePath.lastIndexOf("/"), filePath.lastIndexOf("\\"));
	const dot = filePath.lastIndexOf(".");
	if (dot > slash) return filePath.slice(0, dot);
	return filePath;
}

/** Computes the default WAV output path for a stage recording and export track mode. */
export function defaultOutputPath(
	stagePath: string,
	tracks: OutputTracks = "vocal",
): string {
	const trimmed = stagePath.trim();
	if (!trimmed) return "";
	const stem = stripExtension(trimmed);
	const suffix = tracks === "backing" ? "_backing" : "_vocals";
	return `${stem}${suffix}.wav`;
}
