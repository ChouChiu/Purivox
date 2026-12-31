import { keymap, signal } from "nsh";
import type { MessageKey } from "./i18n";

export type CommandId =
	| "openCommandPalette"
	| "openStage"
	| "addSources"
	| "addFolder"
	| "fetchAudio"
	| "findSongs"
	| "isolateVocals"
	| "cancelJob"
	| "togglePlayback"
	| "cyclePreviewTrack"
	| "toggleLoop"
	| "toggleMute"
	| "waveformZoomIn"
	| "waveformZoomOut"
	| "soloSelectedClip"
	| "toggleSidebar"
	| "goHome"
	| "goStudio"
	| "goSettings"
	| "openSettings";

export type CommandScope = "global" | "studio";

export interface CommandDescriptor {
	readonly id: CommandId;
	readonly labelKey: MessageKey;
	readonly shortcut: string | null;
	readonly scope: CommandScope;
	readonly enabled: () => boolean;
	readonly run: () => void;
}

interface CommandBinding {
	run: () => void;
	enabled?: () => boolean;
}

interface CommandSpec {
	id: CommandId;
	labelKey: MessageKey;
	shortcut: string | null;
	scope: CommandScope;
}

const COMMAND_SPECS: readonly CommandSpec[] = [
	{
		id: "openCommandPalette",
		labelKey: "cmd_palette_open",
		shortcut: "mod+k",
		scope: "global",
	},
	{
		id: "openStage",
		labelKey: "menu_open_stage",
		shortcut: "mod+o",
		scope: "global",
	},
	{
		id: "addSources",
		labelKey: "menu_add_sources",
		shortcut: "mod+shift+o",
		scope: "studio",
	},
	{
		id: "addFolder",
		labelKey: "menu_add_folder",
		shortcut: null,
		scope: "studio",
	},
	{
		id: "fetchAudio",
		labelKey: "menu_fetch_audio",
		shortcut: "mod+d",
		scope: "studio",
	},
	{
		id: "findSongs",
		labelKey: "menu_find_songs",
		shortcut: "f5",
		scope: "studio",
	},
	{
		id: "isolateVocals",
		labelKey: "menu_isolate_vocals",
		shortcut: "mod+enter",
		scope: "studio",
	},
	{
		id: "cancelJob",
		labelKey: "menu_cancel_job",
		shortcut: "escape",
		scope: "global",
	},
	{
		id: "togglePlayback",
		labelKey: "menu_play_pause",
		shortcut: "mod+p",
		scope: "studio",
	},
	{
		id: "cyclePreviewTrack",
		labelKey: "menu_switch_ab",
		shortcut: "mod+shift+a",
		scope: "studio",
	},
	{
		id: "toggleLoop",
		labelKey: "cmd_toggle_loop",
		shortcut: "l",
		scope: "studio",
	},
	{
		id: "toggleMute",
		labelKey: "cmd_toggle_mute",
		shortcut: "m",
		scope: "studio",
	},
	{
		id: "waveformZoomIn",
		labelKey: "cmd_zoom_in",
		shortcut: "mod+=",
		scope: "studio",
	},
	{
		id: "waveformZoomOut",
		labelKey: "cmd_zoom_out",
		shortcut: "mod+-",
		scope: "studio",
	},
	{
		id: "soloSelectedClip",
		labelKey: "cmd_solo_clip",
		shortcut: null,
		scope: "studio",
	},
	{
		id: "toggleSidebar",
		labelKey: "nav_toggle_sidebar",
		shortcut: "mod+\\",
		scope: "global",
	},
	{
		id: "goHome",
		labelKey: "nav_home",
		shortcut: "mod+1",
		scope: "global",
	},
	{
		id: "goStudio",
		labelKey: "nav_mr",
		shortcut: "mod+2",
		scope: "global",
	},
	{
		id: "goSettings",
		labelKey: "nav_settings",
		shortcut: "mod+3",
		scope: "global",
	},
	{
		id: "openSettings",
		labelKey: "menu_settings",
		shortcut: "mod+,",
		scope: "global",
	},
];

const bindings = new Map<CommandId, CommandBinding>();
const registryVersion = signal(0);

function notifyRegistry(): void {
	registryVersion.update((v) => v + 1);
}

/**
 * Registers the live implementation and optional enablement predicate for a command.
 * Returns a cleanup function that removes this registration.
 */
export function registerCommand(
	id: CommandId,
	run: () => void,
	enabled?: () => boolean,
): () => void {
	const entry: CommandBinding = { run, enabled };
	bindings.set(id, entry);
	notifyRegistry();
	return () => {
		if (bindings.get(id) === entry) {
			bindings.delete(id);
			notifyRegistry();
		}
	};
}

/** Returns whether a command is currently registered and enabled (reactive). */
export function isCommandEnabled(id: CommandId): boolean {
	registryVersion();
	const entry = bindings.get(id);
	if (!entry) return false;
	return entry.enabled ? entry.enabled() : true;
}

/** Executes a command if it is registered and currently enabled. */
export function runCommand(id: CommandId): boolean {
	const entry = bindings.get(id);
	if (!entry) return false;
	if (entry.enabled && !entry.enabled()) return false;
	entry.run();
	return true;
}

/** Formats a keystroke string into platform-native display glyphs (e.g. `⌘O` / `Ctrl+O`). */
export function formatShortcut(shortcut: string | null): string {
	if (!shortcut) return "";
	try {
		return keymap.label(shortcut);
	} catch {
		return shortcut;
	}
}

/** Single-source-of-truth command descriptors used by menus, shortcuts, and buttons. */
export const COMMANDS: Record<CommandId, CommandDescriptor> =
	Object.fromEntries(
		COMMAND_SPECS.map((spec) => [
			spec.id,
			{
				id: spec.id,
				labelKey: spec.labelKey,
				shortcut: spec.shortcut,
				scope: spec.scope,
				enabled: () => isCommandEnabled(spec.id),
				run: () => {
					runCommand(spec.id);
				},
			},
		]),
	) as Record<CommandId, CommandDescriptor>;

/** Ordered list of all registered command descriptors. */
export const COMMAND_LIST: readonly CommandDescriptor[] = COMMAND_SPECS.map(
	(spec) => COMMANDS[spec.id],
);
