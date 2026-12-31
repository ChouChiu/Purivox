import { computed } from "nsh";
import { recentSessions } from "../../features/home";
import { loadSession, studioState } from "../../features/reference-removal";
import { COMMANDS, type CommandId, runCommand } from "../../shared/commands";
import { basename } from "../../shared/format";
import { SUPPORTED_LOCALES, t } from "../../shared/i18n";
import {
	language,
	setLanguage,
	setThemeMode,
	type ThemeMode,
	themeMode,
} from "../../shared/store";
import {
	CommandPalette,
	type CommandPaletteItem,
	type IconName,
} from "../../ui";
import { activeSection, navigateTo } from "../navigation";

export interface CommandPaletteModalProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
}

const ACTION_ICONS: Partial<Record<CommandId, IconName>> = {
	openStage: "folder-open",
	addSources: "plus",
	addFolder: "folder-plus",
	fetchAudio: "cloud-download",
	findSongs: "search",
	isolateVocals: "sparkles",
	cancelJob: "x",
	togglePlayback: "play",
	cyclePreviewTrack: "repeat",
	toggleLoop: "repeat",
	toggleMute: "volume-x",
	waveformZoomIn: "zoom-in",
	waveformZoomOut: "zoom-out",
	soloSelectedClip: "headphones",
	toggleSidebar: "panel-left",
	goHome: "home",
	goStudio: "audio-waveform",
	goSettings: "settings",
	openSettings: "settings",
};

const WORKFLOW_IDS: readonly CommandId[] = [
	"openStage",
	"addSources",
	"addFolder",
	"fetchAudio",
	"findSongs",
	"isolateVocals",
	"cancelJob",
	"togglePlayback",
	"cyclePreviewTrack",
	"toggleLoop",
	"toggleMute",
	"waveformZoomIn",
	"waveformZoomOut",
	"soloSelectedClip",
];

const NAV_IDS: readonly CommandId[] = [
	"goHome",
	"goStudio",
	"goSettings",
	"toggleSidebar",
];

/** Global keyboard-first Command Palette aggregating workflow actions, export options, navigation, themes, locales, and recent sessions. */
export function CommandPaletteModal(props: CommandPaletteModalProps) {
	const buildItems = (): {
		items: CommandPaletteItem[];
		iconsById: Record<string, IconName>;
	} => {
		const items: CommandPaletteItem[] = [];
		const iconsById: Record<string, IconName> = {};

		const actionGroup = t("cmd_palette_group_actions");
		for (const id of WORKFLOW_IDS) {
			const cmd = COMMANDS[id];
			const itemId = `cmd:${id}`;
			items.push({
				id: itemId,
				label: t(cmd.labelKey),
				group: actionGroup,
				shortcut: cmd.shortcut ?? undefined,
				disabled: !cmd.enabled(),
				keywords: [id, cmd.labelKey],
			});
			iconsById[itemId] = ACTION_ICONS[id] ?? "command";
		}

		const presetGroup = t("cmd_palette_group_presets");
		const busy = studioState.busy();
		const tr = studioState.tracks();

		const trackModes = [
			{ id: "vocal" as const, label: t("output_tracks_vocal") },
			{ id: "backing" as const, label: t("output_tracks_backing") },
			{ id: "both" as const, label: t("output_tracks_both") },
		];
		for (const m of trackModes) {
			const itemId = `tracks:${m.id}`;
			items.push({
				id: itemId,
				label: `${t("output_tracks")}: ${m.label}`,
				group: presetGroup,
				checked: tr === m.id,
				disabled: busy,
				keywords: ["export", "tracks", m.id],
			});
			iconsById[itemId] = "layers";
		}

		items.push({
			id: "toggle:align",
			label: t("auto_align_label"),
			group: presetGroup,
			checked: studioState.align(),
			disabled: busy,
			keywords: ["align", "drift"],
		});
		iconsById["toggle:align"] = "sliders";

		const viewGroup = t("cmd_palette_group_view");
		const curSection = activeSection();
		for (const id of NAV_IDS) {
			const cmd = COMMANDS[id];
			const itemId = `cmd:${id}`;
			const checked =
				(id === "goHome" && curSection === "home") ||
				(id === "goStudio" && curSection === "studio") ||
				(id === "goSettings" && curSection === "settings");
			items.push({
				id: itemId,
				label: t(cmd.labelKey),
				group: viewGroup,
				shortcut: cmd.shortcut ?? undefined,
				checked,
				keywords: [id],
			});
			iconsById[itemId] = ACTION_ICONS[id] ?? "command";
		}

		const themes: { id: ThemeMode; label: string; icon: IconName }[] = [
			{ id: "system", label: t("theme_auto"), icon: "monitor" },
			{ id: "light", label: t("theme_light"), icon: "sun" },
			{ id: "dark", label: t("theme_dark"), icon: "moon" },
		];
		for (const th of themes) {
			const itemId = `theme:${th.id}`;
			items.push({
				id: itemId,
				label: `${t("theme_label")}: ${th.label}`,
				group: viewGroup,
				checked: themeMode() === th.id,
				keywords: ["theme", "appearance", th.id],
			});
			iconsById[itemId] = th.icon;
		}

		for (const loc of SUPPORTED_LOCALES) {
			const itemId = `lang:${loc.code}`;
			items.push({
				id: itemId,
				label: `${t("lang_label")}: ${loc.label}`,
				group: viewGroup,
				checked: language() === loc.code,
				keywords: ["language", loc.code, loc.label],
			});
			iconsById[itemId] = "globe";
		}

		const recents = recentSessions();
		if (recents.length > 0) {
			const recentGroup = t("cmd_palette_group_recent");
			for (const session of recents) {
				const itemId = `recent:${session.id}`;
				items.push({
					id: itemId,
					label: basename(session.stagePath),
					group: recentGroup,
					keywords: [session.stagePath, ...session.sourcePaths],
				});
				iconsById[itemId] = "clock";
			}
		}

		return { items, iconsById };
	};

	const handleSelect = (id: string) => {
		if (id.startsWith("cmd:")) {
			const cmdId = id.slice(4) as CommandId;
			runCommand(cmdId);
			return;
		}
		if (id.startsWith("tracks:")) {
			const mode = id.slice(7) as "vocal" | "backing" | "both";
			studioState.setTracks(mode);
			navigateTo("studio");
			return;
		}
		if (id === "toggle:align") {
			studioState.setAlign(!studioState.align());
			return;
		}
		if (id.startsWith("theme:")) {
			setThemeMode(id.slice(6) as ThemeMode);
			return;
		}
		if (id.startsWith("lang:")) {
			setLanguage(id.slice(5) as (typeof SUPPORTED_LOCALES)[number]["code"]);
			return;
		}
		if (id.startsWith("recent:")) {
			const sid = id.slice(7);
			const session = recentSessions().find((s) => s.id === sid);
			if (session) {
				void loadSession(session.stagePath, session.sourcePaths);
				navigateTo("studio");
			}
		}
	};

	const built = computed(() => {
		if (!props.open) {
			return {
				items: [] as CommandPaletteItem[],
				iconsById: {} as Record<string, IconName>,
			};
		}
		return buildItems();
	});

	return (
		<CommandPalette
			open={props.open}
			onOpenChange={props.onOpenChange}
			items={built().items}
			iconsById={built().iconsById}
			placeholder={t("cmd_palette_placeholder")}
			emptyText={t("cmd_palette_empty")}
			hintText={t("cmd_palette_hint")}
			accessibilityLabel={t("cmd_palette_open")}
			testID="command-palette-dialog"
			onSelect={handleSelect}
		/>
	);
}
