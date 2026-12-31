import { expect, open, test } from "nsh/test";

test("renders Purivox shell and navigates Home -> Studio -> Settings -> Studio while preserving Studio state", async () => {
	const app = await open("./App.tsx", { width: 1200, height: 800 });

	// Default landing screen is Home (zh_cn by default).
	expect(app.texts()).toContain("Purivox");
	expect(app.shows("id:home-open-workspace")).toBe(true);

	// Navigate to Studio via Home launchpad CTA.
	await app.press("id:home-open-workspace");
	expect(app.shows("id:studio-params-card")).toBe(true);
	expect(app.shows("id:home-open-workspace")).toBe(false);

	// Mutate Studio state: select "仅垫音" (backing), toggle align switch, and edit output path.
	await app.press("id:studio-tracks-segment >> text:仅垫音");
	await app.press("id:studio-advanced-dsp-toggle");
	await app.press("id:studio-align-switch");
	await app.type("id:studio-output-path-input", "/tmp/concert_backing.wav");
	expect(app.value("id:studio-output-path-input")).toBe(
		"/tmp/concert_backing.wav",
	);

	// Switch to Settings.
	await app.press("id:nav-settings");
	expect(app.shows("id:settings-language")).toBe(true);
	expect(app.shows("id:studio-params-card")).toBe(false);

	// Switch to Home, then back to Studio.
	await app.press("id:nav-home");
	expect(app.shows("id:home-open-workspace")).toBe(true);

	await app.press("id:nav-studio");
	expect(app.shows("id:studio-params-card")).toBe(true);

	// Studio state must persist across tab switches because StudioPage stays mounted.
	expect(app.value("id:studio-output-path-input")).toBe(
		"/tmp/concert_backing.wav",
	);
	expect(app.accessibility("id:studio-align-switch")?.checked).toBe("false");
});

test("language switching (zh_cn -> en_us -> zh_tw) updates live UI text", async () => {
	const app = await open("./App.tsx", { width: 1200, height: 800 });

	// Default zh_cn copy on Home.
	expect(app.texts()).toContain("欢迎使用 Purivox");

	// Open Settings and switch to English (en_us).
	await app.press("id:nav-settings");
	await app.press("id:settings-language");
	await app.press("text:English");

	expect(app.texts()).toContain("Settings");
	expect(app.texts()).toContain("Appearance");

	// Verify Home copy updated live to English.
	await app.press("id:nav-home");
	expect(app.texts()).toContain("Welcome to Purivox");

	// Switch to Traditional Chinese (zh_tw) via the sidebar language menu.
	await app.press("id:sidebar-language-btn");
	await app.press("text:正體中文");

	expect(app.texts()).toContain("歡迎使用 Purivox");
	expect(app.texts()).toContain("墊音消除");
});

test("appearance / theme switching updates persisted settings across light, dark, and system", async () => {
	const app = await open("./App.tsx", { width: 1200, height: 800 });

	await app.press("id:nav-settings");

	// Switch to Light via Settings SegmentedControl.
	await app.press("id:settings-theme >> text:浅色");
	expect(JSON.parse(app.storage()["purivox.settings.v1"]).themeMode).toBe(
		"light",
	);

	// Switch to Dark via Settings SegmentedControl.
	await app.press("id:settings-theme >> text:深色");
	expect(JSON.parse(app.storage()["purivox.settings.v1"]).themeMode).toBe(
		"dark",
	);

	// Switch back to System via sidebar 3-option theme segmented control.
	await app.press("id:sidebar-theme-toggle >> label:跟随系统");
	expect(JSON.parse(app.storage()["purivox.settings.v1"]).themeMode).toBe(
		"system",
	);

	// Switch to Light via sidebar 3-option theme segmented control.
	await app.press("id:sidebar-theme-toggle >> label:浅色");
	expect(JSON.parse(app.storage()["purivox.settings.v1"]).themeMode).toBe(
		"light",
	);
});

test("opens and closes unified Import Audio dialog from Home across Local, Results, and Cache tabs", async () => {
	const app = await open("./App.tsx", { width: 1200, height: 800 });

	// Open unified Import Audio dialog from Home (defaults to Local files tab).
	await app.press("id:home-import-audio");
	expect(app.shows("id:download-dialog")).toBe(true);
	expect(app.shows("id:import-choose-files-btn")).toBe(true);

	// Switch to Search results tab and verify query input works.
	await app.press("id:download-tabs >> text:搜索结果");
	expect(app.shows("id:download-query-input")).toBe(true);
	await app.type("id:download-query-input", "live performance");
	expect(app.value("id:download-query-input")).toBe("live performance");

	// Switch to Downloaded cache tab and verify filter input appears.
	await app.press("id:download-tabs >> text:已下载");
	expect(app.shows("id:download-cache-filter")).toBe(true);

	// Close dialog.
	await app.press("id:download-close-btn");
	expect(app.shows("id:download-dialog")).toBe(false);
});

test("Studio parameter controls update tracks, strength, and align", async () => {
	const app = await open("./App.tsx", { width: 1200, height: 800 });

	await app.press("id:nav-studio");
	expect(app.shows("id:studio-params-card")).toBe(true);

	// Default values: strength 100%; expand Advanced DSP for align on.
	expect(app.texts()).toContain("100%");

	await app.press("id:studio-advanced-dsp-toggle");
	expect(app.accessibility("id:studio-align-switch")?.checked).toBe("true");

	// Switch output tracks: both -> vocal -> backing -> both.
	await app.press("id:studio-tracks-segment >> text:仅消音结果");
	await app.press("id:studio-tracks-segment >> text:仅垫音");
	await app.press("id:studio-tracks-segment >> text:两者都导出");

	// Toggle Auto-align switch.
	await app.press("id:studio-align-switch");
	expect(app.accessibility("id:studio-align-switch")?.checked).toBe("false");

	// Adjust strength via slider drag.
	await app.drag("label:垫音消除强度", { x: -60, y: 0 });
	expect(app.texts()).not.toContain("100%");
});

test("sidebar auto-collapses below 860pt viewport width", async () => {
	const app = await open("./App.tsx", { width: 1200, height: 800 });

	const wideWidth = app.layout("id:app-sidebar")?.width ?? 0;
	expect(wideWidth).toBeGreaterThanOrEqual(200);

	await app.setViewport(720, 640);
	const narrowWidth = app.layout("id:app-sidebar")?.width ?? 0;
	expect(narrowWidth).toBeLessThanOrEqual(64);
});

test("Command Palette opens from sidebar trigger, switches export option, and closes", async () => {
	const app = await open("./App.tsx", { width: 1200, height: 800 });

	expect(app.shows("id:command-palette-dialog")).toBe(false);
	await app.press("id:sidebar-command-palette-btn");
	expect(app.shows("id:command-palette-dialog")).toBe(true);

	// Select an export mode via command palette and confirm navigation to Studio
	await app.press("text:导出内容: 仅消音结果");
	expect(app.shows("id:command-palette-dialog")).toBe(false);
	expect(app.shows("id:studio-params-card")).toBe(true);
});

test("Studio workspace switches cleanly between wide split panes (>= 1024pt) and narrow single column (< 620pt)", async () => {
	const app = await open("./App.tsx", { width: 1200, height: 800 });
	await app.press("id:nav-studio");

	expect(app.shows("id:studio-split-group")).toBe(true);
	expect(app.shows("id:studio-inspector-pane")).toBe(true);
	expect(app.shows("id:studio-canvas-pane")).toBe(true);

	await app.setViewport(560, 680);
	expect(app.shows("id:studio-split-group")).toBe(false);
	expect(app.shows("id:studio-params-card")).toBe(true);
	expect(app.shows("id:studio-preview-deck")).toBe(true);
});

test("Home resume card keeps long stage filenames and badge inside card bounds", async () => {
	const longStage =
		"/tmp/👽 - aespa performing kiss n tell on fns music festival [2130623865135206400].fhls-audio_128000-Audio.mp4";
	const sessions = JSON.stringify([
		{
			id: longStage,
			stagePath: longStage,
			sourcePaths: [
				"/tmp/KISS N TELL [w0t18LgzTSA].wav",
				"/tmp/KISS N TELL (Instrumental).wav",
			],
			updatedAt: Date.now(),
		},
	]);

	const app = await open("./App.tsx", {
		width: 1024,
		height: 720,
		storage: { "purivox.recent_sessions.v1": sessions },
	});

	expect(app.shows("id:home-resume-card")).toBe(true);
	const card = app.layout("id:home-resume-card");
	const button = app.layout("id:home-resume-btn");
	const badge = app.layout("id:home-resume-card >> text:2 个音源");
	const title = app.layout(
		"id:home-resume-card >> text:👽 - aespa performing kiss n tell on fns music festival [2130623865135206400].fhls-audio_128000-Audio.mp4",
	);

	expect(card).toBeDefined();
	expect(button).toBeDefined();
	expect(badge).toBeDefined();
	expect(title).toBeDefined();

	if (card && button && badge && title) {
		const cardRight = card.x + card.width;
		expect(button.x + button.width).toBeLessThanOrEqual(cardRight);
		expect(badge.x + badge.width).toBeLessThanOrEqual(button.x);
		expect(title.x + title.width).toBeLessThanOrEqual(badge.x);
	}

	await app.setViewport(560, 680);
	const narrowCard = app.layout("id:home-resume-card");
	const narrowButton = app.layout("id:home-resume-btn");
	const narrowBadge = app.layout("id:home-resume-card >> text:2 个音源");
	const narrowTitle = app.layout(
		"id:home-resume-card >> text:👽 - aespa performing kiss n tell on fns music festival [2130623865135206400].fhls-audio_128000-Audio.mp4",
	);
	if (narrowCard && narrowButton && narrowBadge && narrowTitle) {
		const narrowRight = narrowCard.x + narrowCard.width;
		expect(narrowButton.x + narrowButton.width).toBeLessThanOrEqual(
			narrowRight,
		);
		expect(narrowBadge.x + narrowBadge.width).toBeLessThanOrEqual(narrowRight);
		expect(narrowTitle.x + narrowTitle.width).toBeLessThanOrEqual(
			narrowBadge.x,
		);
	}
});

test("Settings controls persist cookies, log level, and startup update toggle", async () => {
	const app = await open("./App.tsx", { width: 1200, height: 800 });

	await app.press("id:nav-settings");

	// Select Chrome for browser cookies
	await app.press("id:settings-cookies");
	await app.press("text:Chrome");
	expect(JSON.parse(app.storage()["purivox.settings.v1"]).cookieBrowser).toBe(
		"chrome",
	);

	// Select DEBUG for log level
	await app.press("id:settings-log-level");
	await app.press("text:DEBUG");
	expect(JSON.parse(app.storage()["purivox.settings.v1"]).logLevel).toBe(
		"DEBUG",
	);

	// Toggle startup update check switch
	const before = app.accessibility("id:settings-update-startup")?.checked;
	await app.press("id:settings-update-startup");
	expect(app.accessibility("id:settings-update-startup")?.checked).not.toBe(
		before,
	);
});

test("single-letter shortcuts do not hijack typing l or m in text inputs", async () => {
	const app = await open("./App.tsx", { width: 1200, height: 800 });

	await app.press("id:home-import-audio");
	await app.press("id:download-tabs >> text:搜索结果");
	await app.type("id:download-query-input", "live music");
	expect(app.value("id:download-query-input")).toBe("live music");

	// Switch search source Select to YouTube Music
	await app.press("label:搜索来源");
	await app.press("text:YouTube Music");
	expect(app.texts()).toContain("YouTube Music");

	await app.press("id:download-close-btn");
	expect(app.shows("id:download-dialog")).toBe(false);
});
