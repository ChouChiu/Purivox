import { expect, test } from "nsh/test";
import {
	CATALOGUES,
	type Locale,
	locale,
	type MessageKey,
	SUPPORTED_LOCALES,
	setLocale,
	t,
	translateKey,
} from "./index";

function extractPlaceholders(text: string): string[] {
	const found = new Set<string>();
	for (const match of text.matchAll(/\{([a-zA-Z0-9_]+)\}/g)) {
		if (match[1]) found.add(match[1]);
	}
	return [...found].sort();
}

test("all 5 locales have 100% key parity and matching placeholders", () => {
	const codes = SUPPORTED_LOCALES.map((item) => item.code);
	expect(codes).toEqual(["zh_cn", "zh_tw", "en_us", "ja_jp", "ko_kr"]);

	const canonicalKeys = Object.keys(CATALOGUES.en_us).sort() as MessageKey[];
	expect(canonicalKeys.length).toBeGreaterThan(200);

	for (const code of codes) {
		const catalogue = CATALOGUES[code];
		const keys = Object.keys(catalogue).sort();
		expect(keys).toEqual(canonicalKeys);

		for (const key of canonicalKeys) {
			const value = catalogue[key];
			expect(value.trim().length).toBeGreaterThan(0);
			expect(extractPlaceholders(value)).toEqual(
				extractPlaceholders(CATALOGUES.en_us[key]),
			);
		}
	}
});

test("zh_tw uses authentic Taiwanese terminology and avoids simplified terms", () => {
	const twValues = Object.values(CATALOGUES.zh_tw).join("\n");

	// Must use Taiwanese terms
	expect(CATALOGUES.zh_tw.audio_sample_rate).toBe("取樣率");
	expect(CATALOGUES.zh_tw.audio_bit_depth).toBe("位元深度");
	expect(CATALOGUES.zh_tw.audio_file_size).toBe("檔案大小");
	expect(CATALOGUES.zh_tw.stage_analyze).toBe("辨識歌曲");
	expect(CATALOGUES.zh_tw.stage_add_folder).toBe("加入資料夾…");
	expect(CATALOGUES.zh_tw.mr_audio_label).toBe("舞台 / 現場錄音");
	expect(CATALOGUES.zh_tw.sources_title).toBe("歌曲音源");
	expect(CATALOGUES.zh_tw.track_vocal).toBe("消音結果");
	expect(CATALOGUES.zh_tw.track_backing).toBe("墊音");

	// Must not leak simplified Chinese or mainland terminology
	for (const forbidden of [
		"文件",
		"采样率",
		"识别",
		"文件夹",
		"音频",
		"设置",
	]) {
		expect(twValues.includes(forbidden)).toBe(false);
	}
});

test("copy hygiene: single ellipsis and canonical product lexicon", () => {
	// No ASCII triple-dot ellipses in any locale
	for (const { code } of SUPPORTED_LOCALES) {
		const catalogue = CATALOGUES[code];
		for (const value of Object.values(catalogue)) {
			expect(value.includes("...")).toBe(false);
		}
	}

	// Dialog triggers carry trailing ellipsis
	expect(CATALOGUES.en_us.browse.endsWith("…")).toBe(true);
	expect(CATALOGUES.en_us.download_button.endsWith("…")).toBe(true);
	expect(CATALOGUES.en_us.menu_settings.endsWith("…")).toBe(true);
	expect(CATALOGUES.en_us.stage_add_sources.endsWith("…")).toBe(true);
});

test("t() and translateKey() react to setLocale() and interpolate vars", () => {
	const initial: Locale = locale();
	try {
		setLocale("en_us");
		expect(locale()).toBe("en_us");
		expect(t("stage_analyze")).toBe("Find songs");
		expect(t("stage_folder_added", { count: 4 })).toBe(
			"Added 4 song sources from the folder.",
		);
		expect(
			translateKey("stage_render_clip", {
				current: "2",
				total: "5",
				name: "song.wav",
			}),
		).toBe("Processing 2/5: song.wav");
		expect(translateKey("unknown_dynamic_key")).toBe("unknown_dynamic_key");

		setLocale("zh_tw");
		expect(t("stage_analyze")).toBe("辨識歌曲");

		setLocale("ja_jp");
		expect(t("track_vocal")).toBe("ライブボーカル");
		expect(t("track_backing")).toBe("バッキング");

		setLocale("ko_kr");
		expect(t("track_vocal")).toBe("라이브 보컬");
		expect(t("track_backing")).toBe("백킹");
	} finally {
		setLocale(initial);
	}
});
