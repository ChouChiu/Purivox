import { batch, Storage, setColorScheme, signal } from "nsh";
import { purivoxNative } from "./audio/nativeClient";
import {
	COOKIE_BROWSERS,
	COOKIE_KEYRINGS,
	type CookieBrowser,
	type CookieKeyring,
} from "./audio/types";
import { isLocale, type Locale, locale, setLocale } from "./i18n";

export type ThemeMode = "system" | "light" | "dark";

export const THEME_MODES: readonly ThemeMode[] = ["system", "light", "dark"];

export type LogLevel = "DEBUG" | "INFO" | "WARNING" | "ERROR" | "CRITICAL";

export const LOG_LEVELS: readonly LogLevel[] = [
	"DEBUG",
	"INFO",
	"WARNING",
	"ERROR",
	"CRITICAL",
];

export interface UpdateInfo {
	version: string;
	url: string;
	notes: string;
	publishedAt?: string | null;
}

interface PersistedSettings {
	language: Locale;
	themeMode: ThemeMode;
	logLevel: LogLevel;
	cookieBrowser: CookieBrowser;
	cookieKeyring: CookieKeyring;
	wrapperLiteUrl: string;
	mediaUserTokenConfigured: boolean;
	checkUpdatesOnStartup: boolean;
	inspectorWidth: number;
	waveformCompare: boolean;
}

const STORAGE_KEY = "purivox.settings.v1";
const MIN_INSPECTOR_WIDTH = 280;
const MAX_INSPECTOR_WIDTH = 460;

const DEFAULT_SETTINGS: PersistedSettings = {
	language: "zh_cn",
	themeMode: "system",
	logLevel: "INFO",
	cookieBrowser: "none",
	cookieKeyring: "auto",
	wrapperLiteUrl: "http://127.0.0.1:12340",
	mediaUserTokenConfigured: false,
	checkUpdatesOnStartup: true,
	inspectorWidth: 340,
	waveformCompare: true,
};

function clampInspectorWidth(width: number): number {
	if (!Number.isFinite(width)) return DEFAULT_SETTINGS.inspectorWidth;
	return Math.max(
		MIN_INSPECTOR_WIDTH,
		Math.min(MAX_INSPECTOR_WIDTH, Math.round(width)),
	);
}

function isThemeMode(value: unknown): value is ThemeMode {
	return (
		typeof value === "string" &&
		(THEME_MODES as readonly string[]).includes(value)
	);
}

function isLogLevel(value: unknown): value is LogLevel {
	return (
		typeof value === "string" &&
		(LOG_LEVELS as readonly string[]).includes(value)
	);
}

function isCookieBrowser(value: unknown): value is CookieBrowser {
	return (
		typeof value === "string" &&
		(COOKIE_BROWSERS as readonly string[]).includes(value)
	);
}

function isCookieKeyring(value: unknown): value is CookieKeyring {
	return (
		typeof value === "string" &&
		(COOKIE_KEYRINGS as readonly string[]).includes(value)
	);
}

const _themeMode = signal<ThemeMode>(DEFAULT_SETTINGS.themeMode);
const _logLevel = signal<LogLevel>(DEFAULT_SETTINGS.logLevel);
const _cookieBrowser = signal<CookieBrowser>(DEFAULT_SETTINGS.cookieBrowser);
const _cookieKeyring = signal<CookieKeyring>(DEFAULT_SETTINGS.cookieKeyring);
const _wrapperLiteUrl = signal<string>(DEFAULT_SETTINGS.wrapperLiteUrl);
const _mediaUserTokenSaved = signal<boolean>(
	DEFAULT_SETTINGS.mediaUserTokenConfigured,
);
const _checkUpdatesOnStartup = signal<boolean>(
	DEFAULT_SETTINGS.checkUpdatesOnStartup,
);
const _inspectorWidth = signal<number>(DEFAULT_SETTINGS.inspectorWidth);
const _waveformCompare = signal<boolean>(DEFAULT_SETTINGS.waveformCompare);
const _updateInfo = signal<UpdateInfo | null>(null);
const _updateChecking = signal<boolean>(false);
const _updateError = signal<string | null>(null);
const _settingsLoaded = signal<boolean>(false);

/** Active UI language (backed by the i18n locale signal). */
export const language = (): Locale => locale();

/** Active appearance preference (`"system" | "light" | "dark"`). */
export const themeMode = (): ThemeMode => _themeMode();

/** Active runtime log verbosity. */
export const logLevel = (): LogLevel => _logLevel();

/** Browser whose cookies yt-dlp may borrow when fetching audio. */
export const cookieBrowser = (): CookieBrowser => _cookieBrowser();

/** Linux keyring backend used to decrypt browser cookies. */
export const cookieKeyring = (): CookieKeyring => _cookieKeyring();

/** Base URL of the local wrapper-lite Apple Music decryption service. */
export const wrapperLiteUrl = (): string => _wrapperLiteUrl();

/** Whether an Apple Music media-user-token has been saved in secure storage. */
export const mediaUserTokenSaved = (): boolean => _mediaUserTokenSaved();

/** Whether Purivox checks GitHub releases on launch. */
export const checkUpdatesOnStartup = (): boolean => _checkUpdatesOnStartup();

/** Persisted Studio left inspector width in points (`280..460`). */
export const inspectorWidth = (): number => _inspectorWidth();

/** Whether the waveform canvas overlays the original stage ghost envelope during track comparison. */
export const waveformCompare = (): boolean => _waveformCompare();

/** Latest available update metadata, or `null` if up-to-date / unchecked. */
export const updateInfo = (): UpdateInfo | null => _updateInfo();

/** Whether an update check is currently in flight. */
export const updateChecking = (): boolean => _updateChecking();

/** Most recent update-check error message, if any. */
export const updateError = (): string | null => _updateError();

/** Whether persisted settings have finished loading from `Storage`. */
export const settingsLoaded = (): boolean => _settingsLoaded();

function snapshotSettings(): PersistedSettings {
	return {
		language: locale(),
		themeMode: _themeMode(),
		logLevel: _logLevel(),
		cookieBrowser: _cookieBrowser(),
		cookieKeyring: _cookieKeyring(),
		wrapperLiteUrl: _wrapperLiteUrl(),
		mediaUserTokenConfigured: _mediaUserTokenSaved(),
		checkUpdatesOnStartup: _checkUpdatesOnStartup(),
		inspectorWidth: _inspectorWidth(),
		waveformCompare: _waveformCompare(),
	};
}

function persistSettings(): void {
	const payload = JSON.stringify(snapshotSettings());
	void Storage.setItem(STORAGE_KEY, payload).catch(() => {
		// Ignore quota or sandbox storage failures without crashing the UI.
	});
}

function applyColorScheme(mode: ThemeMode): void {
	try {
		setColorScheme(mode);
	} catch {
		// Headless or test hosts without a color-scheme backend can ignore this.
	}
}

/** Sets the UI language and persists it to NSH Storage. */
export function setLanguage(next: Locale): void {
	if (!isLocale(next)) return;
	setLocale(next);
	persistSettings();
}

/** Sets the appearance mode, applies it natively, and persists it. */
export function setThemeMode(next: ThemeMode): void {
	if (!isThemeMode(next)) return;
	_themeMode.set(next);
	applyColorScheme(next);
	persistSettings();
}

function applyLogLevel(level: LogLevel): void {
	try {
		const mapped =
			level === "CRITICAL"
				? "error"
				: level === "WARNING"
					? "warn"
					: level.toLowerCase();
		purivoxNative.setLogLevel?.(mapped);
	} catch {
		// Ignore when native logging bridge is unavailable in tests.
	}
}

/** Sets the log level and persists it. */
export function setLogLevel(next: LogLevel): void {
	if (!isLogLevel(next)) return;
	_logLevel.set(next);
	applyLogLevel(next);
	persistSettings();
}

/** Sets the browser cookie source and persists it. */
export function setCookieBrowser(next: CookieBrowser): void {
	if (!isCookieBrowser(next)) return;
	_cookieBrowser.set(next);
	persistSettings();
}

/** Sets the Linux cookie decryption keyring backend and persists it. */
export function setCookieKeyring(next: CookieKeyring): void {
	if (!isCookieKeyring(next)) return;
	_cookieKeyring.set(next);
	persistSettings();
}

function normalizeWrapperLiteUrl(value: string): string {
	return value.trim().replace(/\/+$/, "");
}

/** Sets the local wrapper-lite URL and persists it with ordinary settings. */
export function setWrapperLiteUrl(next: string): void {
	if (typeof next !== "string") return;
	_wrapperLiteUrl.set(normalizeWrapperLiteUrl(next));
	persistSettings();
}

/** Records whether a media-user-token is stored in the OS credential store. */
export function setMediaUserTokenConfigured(next: boolean): void {
	_mediaUserTokenSaved.set(Boolean(next));
	persistSettings();
}

/** Toggles startup update checks and persists the preference. */
export function setCheckUpdatesOnStartup(next: boolean): void {
	_checkUpdatesOnStartup.set(Boolean(next));
	persistSettings();
}

/** Updates and persists the Studio left inspector panel width. */
export function setInspectorWidth(next: number): void {
	const clamped = clampInspectorWidth(next);
	if (_inspectorWidth() === clamped) return;
	_inspectorWidth.set(clamped);
	persistSettings();
}

/** Toggles and persists the waveform ghost-compare overlay preference. */
export function setWaveformCompare(next: boolean): void {
	_waveformCompare.set(Boolean(next));
	persistSettings();
}

/** Updates the transient release-check state. */
export function setUpdateState(next: {
	info?: UpdateInfo | null;
	checking?: boolean;
	error?: string | null;
}): void {
	batch(() => {
		if (next.info !== undefined) _updateInfo.set(next.info);
		if (next.checking !== undefined) _updateChecking.set(next.checking);
		if (next.error !== undefined) _updateError.set(next.error);
	});
}

/** Loads persisted settings from NSH `Storage` and applies locale & appearance. */
export async function loadSettings(): Promise<void> {
	try {
		const raw = await Storage.getItem(STORAGE_KEY);
		if (raw) {
			const parsed: unknown = JSON.parse(raw);
			if (typeof parsed === "object" && parsed !== null) {
				const data = parsed as Record<string, unknown>;
				batch(() => {
					if (isLocale(data.language)) setLocale(data.language);
					if (isThemeMode(data.themeMode)) _themeMode.set(data.themeMode);
					if (isLogLevel(data.logLevel)) _logLevel.set(data.logLevel);
					if (isCookieBrowser(data.cookieBrowser)) {
						_cookieBrowser.set(data.cookieBrowser);
					}
					if (isCookieKeyring(data.cookieKeyring)) {
						_cookieKeyring.set(data.cookieKeyring);
					}
					if (typeof data.wrapperLiteUrl === "string") {
						_wrapperLiteUrl.set(
							normalizeWrapperLiteUrl(data.wrapperLiteUrl) ||
								DEFAULT_SETTINGS.wrapperLiteUrl,
						);
					}
					if (typeof data.mediaUserTokenConfigured === "boolean") {
						_mediaUserTokenSaved.set(data.mediaUserTokenConfigured);
					}
					if (typeof data.checkUpdatesOnStartup === "boolean") {
						_checkUpdatesOnStartup.set(data.checkUpdatesOnStartup);
					}
					if (typeof data.inspectorWidth === "number") {
						_inspectorWidth.set(clampInspectorWidth(data.inspectorWidth));
					}
					if (typeof data.waveformCompare === "boolean") {
						_waveformCompare.set(data.waveformCompare);
					}
				});
			}
		}
	} catch {
		// Corrupted or unavailable storage falls back to defaults.
	} finally {
		applyColorScheme(_themeMode());
		applyLogLevel(_logLevel());
		_settingsLoaded.set(true);
	}
}

/** Resets all app settings to defaults and clears the persisted entry. */
export async function resetSettings(): Promise<void> {
	batch(() => {
		setLocale(DEFAULT_SETTINGS.language);
		_themeMode.set(DEFAULT_SETTINGS.themeMode);
		_logLevel.set(DEFAULT_SETTINGS.logLevel);
		_cookieBrowser.set(DEFAULT_SETTINGS.cookieBrowser);
		_cookieKeyring.set(DEFAULT_SETTINGS.cookieKeyring);
		_wrapperLiteUrl.set(DEFAULT_SETTINGS.wrapperLiteUrl);
		_mediaUserTokenSaved.set(DEFAULT_SETTINGS.mediaUserTokenConfigured);
		_checkUpdatesOnStartup.set(DEFAULT_SETTINGS.checkUpdatesOnStartup);
		_inspectorWidth.set(DEFAULT_SETTINGS.inspectorWidth);
		_waveformCompare.set(DEFAULT_SETTINGS.waveformCompare);
		_updateInfo.set(null);
		_updateChecking.set(false);
		_updateError.set(null);
	});
	applyColorScheme(DEFAULT_SETTINGS.themeMode);
	try {
		await Storage.removeItem(STORAGE_KEY);
	} catch {
		// Ignore removal errors in restricted environments.
	}
}
