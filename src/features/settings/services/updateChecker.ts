import { purivoxNative } from "../../../shared/audio/nativeClient";
import { t } from "../../../shared/i18n";
import { setUpdateState, updateChecking } from "../../../shared/store";
import { toast } from "../../../ui";

const RELEASES_API_URL =
	"https://api.github.com/repos/ChouChiu/Purivox/releases/latest";

export function compareSemver(a: string, b: string): number {
	const pa = a.replace(/^v/i, "").split(".").map(Number);
	const pb = b.replace(/^v/i, "").split(".").map(Number);
	const len = Math.max(pa.length, pb.length);
	for (let i = 0; i < len; i++) {
		const da = pa[i] ?? 0;
		const db = pb[i] ?? 0;
		if (da !== db) return da - db;
	}
	return 0;
}

/** Checks GitHub Releases for a newer version of Purivox. */
export async function checkForUpdates(silent = false): Promise<boolean> {
	if (updateChecking()) return false;
	setUpdateState({ checking: true, error: null });
	const installed = purivoxNative.version();
	try {
		const response = await fetch(RELEASES_API_URL, {
			headers: { Accept: "application/vnd.github+json" },
		});
		if (!response.ok) {
			throw new Error(`HTTP ${response.status}`);
		}
		const data = (await response.json()) as {
			tag_name?: string;
			html_url?: string;
			body?: string;
			published_at?: string;
		};
		const latest = (data.tag_name ?? "").replace(/^v/i, "");
		if (latest && compareSemver(latest, installed) > 0) {
			setUpdateState({
				checking: false,
				info: {
					version: latest,
					url:
						data.html_url ??
						`https://github.com/ChouChiu/Purivox/releases/tag/v${latest}`,
					notes: data.body ?? "",
					publishedAt: data.published_at ?? null,
				},
			});
			return true;
		}
		setUpdateState({ checking: false, info: null });
		if (!silent) {
			toast.success(
				t("done_title"),
				t("update_latest", { version: installed }),
			);
		}
		return false;
	} catch (error) {
		const msg = error instanceof Error ? error.message : String(error);
		setUpdateState({ checking: false, error: msg });
		if (!silent) {
			toast.error(t("err_title"), t("update_failed", { msg }));
		}
		return false;
	}
}
