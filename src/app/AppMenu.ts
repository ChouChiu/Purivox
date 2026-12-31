import { effect, openUrl, platform } from "nsh";
import { Menu as DesktopMenu, type MenuItem } from "nsh/desktop";
import { COMMANDS } from "../shared/commands";
import { SUPPORTED_LOCALES, t } from "../shared/i18n";
import {
	language,
	setLanguage,
	setThemeMode,
	type ThemeMode,
	themeMode,
} from "../shared/store";

const RELEASES_URL = "https://github.com/ChouChiu/Purivox/releases";
const ISSUES_URL = "https://github.com/ChouChiu/Purivox/issues/new";

export interface AppMenuHooks {
	onCheckUpdates: () => void;
	onShowShortcuts?: () => void;
}

function cmdItem(id: keyof typeof COMMANDS): MenuItem {
	const cmd = COMMANDS[id];
	return {
		label: t(cmd.labelKey),
		shortcut: cmd.shortcut ?? undefined,
		disabled: !cmd.enabled(),
		onSelect: () => cmd.run(),
	};
}

/**
 * Keeps the native desktop application menu synchronized with the active
 * locale, appearance, and command enablement state.
 */
export function syncApplicationMenu(hooks: AppMenuHooks): void {
	if (!platform.desktop) return;

	effect(() => {
		const currentLang = language();
		const currentTheme = themeMode();

		const appearanceItems: MenuItem[] = (
			[
				["system", t("theme_auto")],
				["light", t("theme_light")],
				["dark", t("theme_dark")],
			] as [ThemeMode, string][]
		).map(([mode, label]) => ({
			label,
			checked: currentTheme === mode,
			onSelect: () => setThemeMode(mode),
		}));

		const languageItems: MenuItem[] = SUPPORTED_LOCALES.map((entry) => ({
			label: entry.label,
			checked: currentLang === entry.code,
			onSelect: () => setLanguage(entry.code),
		}));

		const items: MenuItem[] = [
			{
				label: "Purivox",
				submenu: [
					{ role: "about", label: t("menu_app_about") },
					{ type: "separator" },
					cmdItem("openSettings"),
					{
						label: t("menu_check_updates"),
						onSelect: hooks.onCheckUpdates,
					},
					{ type: "separator" },
					{ role: "hide" },
					...(platform.os === "macos"
						? ([{ role: "hideOthers" }, { role: "showAll" }] as MenuItem[])
						: []),
					{ type: "separator" },
					{ role: "quit" },
				],
			},
			{
				label: t("menu_file"),
				submenu: [
					cmdItem("openStage"),
					cmdItem("addSources"),
					cmdItem("addFolder"),
					{ type: "separator" },
					cmdItem("fetchAudio"),
				],
			},
			{
				label: t("menu_edit"),
				submenu: [
					{ role: "undo" },
					{ role: "redo" },
					{ type: "separator" },
					{ role: "cut" },
					{ role: "copy" },
					{ role: "paste" },
					{ role: "selectAll" },
				],
			},
			{
				label: t("menu_isolation"),
				submenu: [
					cmdItem("findSongs"),
					cmdItem("isolateVocals"),
					cmdItem("cancelJob"),
					{ type: "separator" },
					cmdItem("togglePlayback"),
					cmdItem("cyclePreviewTrack"),
					cmdItem("toggleLoop"),
					cmdItem("toggleMute"),
				],
			},
			{
				label: t("menu_view"),
				submenu: [
					cmdItem("openCommandPalette"),
					cmdItem("toggleSidebar"),
					{ type: "separator" },
					cmdItem("waveformZoomIn"),
					cmdItem("waveformZoomOut"),
					{ type: "separator" },
					{ label: t("menu_appearance"), submenu: appearanceItems },
					{ label: t("menu_language"), submenu: languageItems },
					{ type: "separator" },
					{ role: "toggleFullScreen" },
				],
			},
			{
				label: t("menu_window"),
				submenu: [{ role: "minimize" }, { role: "zoom" }, { role: "close" }],
			},
			{
				label: t("menu_help"),
				submenu: [
					...(hooks.onShowShortcuts
						? [
								{
									label: t("menu_shortcuts"),
									onSelect: hooks.onShowShortcuts,
								},
							]
						: []),
					{
						label: t("menu_release_page"),
						onSelect: () => {
							void openUrl(RELEASES_URL).catch(() => {});
						},
					},
					{
						label: t("menu_report_issue"),
						onSelect: () => {
							void openUrl(ISSUES_URL).catch(() => {});
						},
					},
				],
			},
		];

		try {
			DesktopMenu.setApplicationMenu(items);
		} catch {
			// Ignore on headless or non-menu hosts.
		}
	});
}
