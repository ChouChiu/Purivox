import { t } from "../../../shared/i18n";

/** Formats an audio channel count into localized Mono / Stereo / N-channel text. */
export function formatChannels(channels: number): string {
	if (channels === 1) return t("audio_mono");
	if (channels === 2) return t("audio_stereo");
	return t("audio_channel_count", { count: channels });
}
