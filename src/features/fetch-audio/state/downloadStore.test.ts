import { expect, test } from "nsh/test";
import { setNativeAdapter } from "../../../shared/audio/nativeClient";
import type { CachedTrack, TrackInfo } from "../../../shared/audio/types";
import {
	cancelActiveDownload,
	downloadActiveTab,
	downloadBusy,
	downloadCache,
	downloadFilteredCache,
	downloadIsUrl,
	downloadProgress,
	downloadResults,
	fetchDownloadUrl,
	resetDownloadStore,
	runDownloadSearch,
	setDownloadCacheFilter,
	setDownloadQuery,
	setDownloadSource,
} from "./downloadStore";

test("downloadStore handles search, URL detection, fetch progress, and cancellation", async () => {
	resetDownloadStore();
	const sampleTrack: TrackInfo = {
		url: "https://youtu.be/abc123",
		identifier: "abc123",
		title: "Live Encore",
		uploader: "Stage Channel",
		credit: "Stage Channel",
		duration: 215,
		artists: ["Singer"],
	};
	const cachedItem: CachedTrack = {
		track: sampleTrack,
		path: "/cache/live_encore.wav",
		size: 12_345_678,
		downloaded: "2026-12-06T00:00:00Z",
	};

	const cacheItems: CachedTrack[] = [];
	setNativeAdapter({
		downloads: {
			looksLikeUrl: (text) => /^https?:\/\//i.test(text.trim()),
			search: async () => [sampleTrack],
			findCached: async () => null,
			listCache: async () => [...cacheItems],
			fetchTrack: async (_url, _c, _k, handle, onProgress) => {
				onProgress({
					value: 50,
					key: "download_progress",
					values: { name: sampleTrack.title },
				});
				if (handle.cancelled) throw new Error("cancelled");
				cacheItems.push(cachedItem);
				return cachedItem;
			},
		},
	});

	try {
		setDownloadQuery("live encore");
		expect(downloadIsUrl()).toBe(false);
		const results = await runDownloadSearch();
		expect(results.length).toBe(1);
		expect(downloadResults()[0]?.title).toBe("Live Encore");

		setDownloadQuery("https://youtu.be/abc123");
		expect(downloadIsUrl()).toBe(true);

		const saved = await fetchDownloadUrl();
		expect(saved?.path).toBe("/cache/live_encore.wav");
		expect(downloadActiveTab()).toBe("cache");
		expect(downloadCache().length).toBe(1);
		expect(downloadProgress()?.value).toBe(100);
		expect(downloadBusy()).toBe(false);

		setDownloadCacheFilter("encore");
		expect(downloadFilteredCache().length).toBe(1);
		setDownloadCacheFilter("nomatch");
		expect(downloadFilteredCache().length).toBe(0);

		cancelActiveDownload();
	} finally {
		setNativeAdapter(null);
		resetDownloadStore();
	}
});

test("downloadStore cancels an in-flight keyword search cleanly", async () => {
	resetDownloadStore();
	let resolveSearch: ((items: TrackInfo[]) => void) | undefined;
	let sawHandleCancelled = false;
	setNativeAdapter({
		downloads: {
			looksLikeUrl: () => false,
			search: (_q, _limit, _ytm, _c, _k, handle) =>
				new Promise<TrackInfo[]>((resolve) => {
					resolveSearch = (items) => {
						sawHandleCancelled = Boolean(handle?.cancelled);
						resolve(items);
					};
				}),
		},
	});

	try {
		setDownloadQuery("slow query");
		const pending = runDownloadSearch();
		expect(downloadBusy()).toBe(true);

		cancelActiveDownload();

		if (resolveSearch) resolveSearch([]);
		const result = await pending;
		expect(sawHandleCancelled).toBe(true);
		expect(result).toEqual([]);
		expect(downloadBusy()).toBe(false);
	} finally {
		setNativeAdapter(null);
		resetDownloadStore();
	}
});

test("downloadStore routes Apple Music search and lossless fetch through the adapter", async () => {
	resetDownloadStore();
	const appleTrack: TrackInfo = {
		url: "https://music.apple.com/us/album/song/123456?i=789012",
		identifier: "789012",
		title: "Lossless Song",
		uploader: "Artist",
		credit: "Artist",
		duration: 200,
		artists: ["Artist"],
	};
	const cachedItem: CachedTrack = {
		track: appleTrack,
		path: "/cache/lossless_song.m4a",
		size: 40_000_000,
		downloaded: "2026-12-16T00:00:00Z",
	};
	let tokenSaved = true;
	let wrapperUrl = "";
	setNativeAdapter({
		downloads: {
			looksLikeUrl: (text) => /^https?:\/\//i.test(text.trim()),
			hasMediaUserToken: async () => tokenSaved,
			searchAppleMusic: async () => [appleTrack],
			findCached: async () => null,
			listCache: async () => [cachedItem],
			fetchAppleMusicTrack: async (_url, wrapper, _handle, onProgress) => {
				wrapperUrl = wrapper;
				onProgress({
					value: 100,
					key: "download_saved",
					values: { name: appleTrack.title },
				});
				return cachedItem;
			},
		},
	});

	try {
		setDownloadSource("appleMusic");
		setDownloadQuery("lossless song");
		const results = await runDownloadSearch();
		expect(results.length).toBe(1);
		expect(downloadResults()[0]?.identifier).toBe("789012");

		setDownloadQuery(appleTrack.url);
		expect(downloadIsUrl()).toBe(true);
		const saved = await fetchDownloadUrl();
		expect(saved?.path).toBe("/cache/lossless_song.m4a");
		expect(wrapperUrl).toBe("http://127.0.0.1:12340");
		expect(downloadActiveTab()).toBe("cache");

		tokenSaved = false;
		setDownloadSource("appleMusic");
		setDownloadQuery("another song");
		const blocked = await runDownloadSearch();
		expect(blocked.length).toBe(0);
	} finally {
		setNativeAdapter(null);
		resetDownloadStore();
	}
});
