import { signal } from "nsh";
import { en_us, type MessageKey } from "./en_us";
import { ja_jp } from "./ja_jp";
import { ko_kr } from "./ko_kr";
import { zh_cn } from "./zh_cn";
import { zh_tw } from "./zh_tw";

export type { MessageKey };

export type Locale = "zh_cn" | "zh_tw" | "en_us" | "ja_jp" | "ko_kr";

export interface LocaleMeta {
	code: Locale;
	label: string;
	bcp47: string;
}

export const SUPPORTED_LOCALES: readonly LocaleMeta[] = [
	{ code: "zh_cn", label: "简体中文", bcp47: "zh-CN" },
	{ code: "zh_tw", label: "正體中文", bcp47: "zh-TW" },
	{ code: "en_us", label: "English", bcp47: "en-US" },
	{ code: "ja_jp", label: "日本語", bcp47: "ja-JP" },
	{ code: "ko_kr", label: "한국어", bcp47: "ko-KR" },
];

export const CATALOGUES: Record<Locale, Record<MessageKey, string>> = {
	zh_cn,
	zh_tw,
	en_us,
	ja_jp,
	ko_kr,
};

export function isLocale(value: unknown): value is Locale {
	return typeof value === "string" && Object.hasOwn(CATALOGUES, value);
}

const currentLocale = signal<Locale>("zh_cn");

/** Active UI locale (reactive). */
export const locale = (): Locale => currentLocale();

/** Switches the active UI locale immediately. */
export function setLocale(next: Locale): void {
	if (!isLocale(next)) return;
	currentLocale.set(next);
}

function interpolate(
	template: string,
	vars?: Record<string, string | number>,
): string {
	if (!vars) return template;
	return template.replace(/\{([a-zA-Z0-9_]+)\}/g, (match, name: string) => {
		if (Object.hasOwn(vars, name)) {
			return String(vars[name]);
		}
		return match;
	});
}

/** Translates a typed message key using the active reactive locale. */
export function t(
	key: MessageKey,
	vars?: Record<string, string | number>,
): string {
	const catalogue = CATALOGUES[currentLocale()];
	const template = catalogue[key];
	return interpolate(template, vars);
}

/**
 * Translates a runtime key (such as a `ProgressEvent.key` or validation key
 * returned by Rust), falling back to the raw key when unrecognized.
 */
export function translateKey(
	key: string,
	vars?: Record<string, string | number>,
): string {
	const catalogue = CATALOGUES[currentLocale()];
	if (Object.hasOwn(catalogue, key)) {
		return interpolate(catalogue[key as MessageKey], vars);
	}
	return key;
}
