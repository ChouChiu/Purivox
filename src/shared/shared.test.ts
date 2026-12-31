import { signal } from "nsh";
import { expect, test } from "nsh/test";
import {
	createAudioPlayer,
	createJobHandle,
	purivoxNative,
} from "./audio/nativeClient";
import {
	COMMANDS,
	isCommandEnabled,
	registerCommand,
	runCommand,
} from "./commands";
import {
	basename,
	defaultOutputPath,
	formatBytes,
	formatClock,
	formatDb,
	formatRange,
	formatSampleRate,
	formatSpeed,
	parseClock,
	parseRange,
} from "./format";
import {
	checkUpdatesOnStartup,
	cookieBrowser,
	language,
	loadSettings,
	logLevel,
	mediaUserTokenSaved,
	resetSettings,
	setCheckUpdatesOnStartup,
	setCookieBrowser,
	setLanguage,
	setLogLevel,
	setMediaUserTokenConfigured,
	setThemeMode,
	setWrapperLiteUrl,
	themeMode,
	wrapperLiteUrl,
} from "./store";

test("format utilities cover clocks, ranges, dBFS, bytes, rates, and paths", () => {
	expect(formatClock(0)).toBe("00:00");
	expect(formatClock(84)).toBe("01:24");
	expect(formatClock(84.256, true)).toBe("01:24.256");
	expect(formatClock(-5, true)).toBe("00:00.000");

	expect(parseClock("01:24")).toBe(84);
	expect(parseClock("01:24.500")).toBe(84.5);
	expect(parseClock("1:02:03.250")).toBe(3723.25);
	expect(parseClock("42.5")).toBe(42.5);
	expect(parseClock("01:60")).toBeNull();
	expect(parseClock("not-a-time")).toBeNull();

	expect(parseRange("00:10.000 - 01:20.500")).toEqual([10, 80.5]);
	expect(parseRange("01:20.000 - 00:10.000")).toBeNull();
	expect(parseRange("00:10.000 - 00:10.000")).toBeNull();
	expect(formatRange(10, 80.5)).toBe("00:10.000 - 01:20.500");

	expect(formatDb(-1.24)).toBe("-1.2 dBFS");
	expect(formatDb(null)).toBe("-∞ dBFS");
	expect(formatDb(Number.NEGATIVE_INFINITY)).toBe("-∞ dBFS");

	expect(formatBytes(0)).toBe("0 B");
	expect(formatBytes(512)).toBe("512 B");
	expect(formatBytes(1024 * 12.4)).toBe("12.4 KB");
	expect(formatBytes(1024 * 1024 * 25.5)).toBe("25.5 MB");

	expect(formatSampleRate(48000)).toBe("48 kHz");
	expect(formatSampleRate(44100)).toBe("44.1 kHz");
	expect(formatSpeed(1.0)).toBe("—");
	expect(formatSpeed(1.015)).toBe("1.015×");

	expect(basename("/tmp/stage/concert.flac")).toBe("concert.flac");
	expect(basename("C:\\Users\\live\\take.wav")).toBe("take.wav");
	expect(defaultOutputPath("/tmp/stage/concert.flac", "vocal")).toBe(
		"/tmp/stage/concert_vocals.wav",
	);
	expect(defaultOutputPath("/tmp/stage/concert.flac", "backing")).toBe(
		"/tmp/stage/concert_backing.wav",
	);
});

test("command registry tracks reactive enablement and runs handlers", () => {
	const ready = signal(false);
	let runs = 0;

	expect(isCommandEnabled("findSongs")).toBe(false);
	expect(runCommand("findSongs")).toBe(false);

	const stop = registerCommand(
		"findSongs",
		() => {
			runs += 1;
		},
		() => ready(),
	);
	try {
		expect(COMMANDS.findSongs.shortcut).toBe("f5");
		expect(COMMANDS.findSongs.enabled()).toBe(false);
		expect(runCommand("findSongs")).toBe(false);
		expect(runs).toBe(0);

		ready.set(true);
		expect(COMMANDS.findSongs.enabled()).toBe(true);
		COMMANDS.findSongs.run();
		expect(runs).toBe(1);
	} finally {
		stop();
	}

	expect(isCommandEnabled("findSongs")).toBe(false);
});

test("store persists settings to NSH Storage and reloads them", async () => {
	await resetSettings();
	try {
		setLanguage("en_us");
		setThemeMode("dark");
		setLogLevel("DEBUG");
		setCookieBrowser("firefox");
		setWrapperLiteUrl("http://127.0.0.1:23456/");
		setMediaUserTokenConfigured(true);
		setCheckUpdatesOnStartup(false);

		// Allow async Storage.setItem microtask to settle before reloading
		await Promise.resolve();
		await loadSettings();

		expect(language()).toBe("en_us");
		expect(themeMode()).toBe("dark");
		expect(logLevel()).toBe("DEBUG");
		expect(cookieBrowser()).toBe("firefox");
		expect(wrapperLiteUrl()).toBe("http://127.0.0.1:23456");
		expect(mediaUserTokenSaved()).toBe(true);
		expect(checkUpdatesOnStartup()).toBe(false);
	} finally {
		await resetSettings();
	}
});

test("nativeClient binds live purivox-native validateJob, plannedOutputs, JobHandle, and AudioPlayer", async () => {
	expect(purivoxNative.version().length).toBeGreaterThan(0);

	const sameInputError = purivoxNative.validateJob({
		stage: "/a/stage.wav",
		sources: ["/a/stage.wav"],
		output: "/a/out.wav",
		strength: 75,
		sigma: 0,
		autoAlign: true,
		tracks: "vocal",
		stack: false,
	});
	expect(sameInputError).not.toBeNull();

	const outputConflictError = purivoxNative.validateJob({
		stage: "/a/stage.wav",
		sources: ["/a/song.wav"],
		output: "/a/song.wav",
		strength: 75,
		sigma: 0,
		autoAlign: true,
		tracks: "vocal",
		stack: false,
	});
	expect(outputConflictError).not.toBeNull();

	expect(purivoxNative.plannedOutputs("/a/take_vocal.wav", "both").length).toBe(
		2,
	);

	const handle = createJobHandle();
	expect(handle.cancelled).toBe(false);
	handle.cancel();
	expect(handle.cancelled).toBe(true);
	handle.dispose();

	const player = createAudioPlayer();
	player.setVolume(0.75);
	player.setMuted(false);
	player.dispose();
});
