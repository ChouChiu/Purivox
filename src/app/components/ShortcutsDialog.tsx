import { platform, Scroll, Text, View } from "nsh";
import {
	COMMAND_LIST,
	type CommandDescriptor,
	type CommandId,
} from "../../shared/commands";
import { type MessageKey, t } from "../../shared/i18n";
import { Button, Dialog, Separator } from "../../ui";

export interface ShortcutsDialogProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
}

interface ShortcutGroup {
	titleKey: MessageKey;
	ids: readonly CommandId[];
}

const SHORTCUT_GROUPS: readonly ShortcutGroup[] = [
	{
		titleKey: "shortcuts_group_file",
		ids: ["openStage", "addSources", "addFolder", "fetchAudio"],
	},
	{
		titleKey: "shortcuts_group_isolation",
		ids: [
			"findSongs",
			"isolateVocals",
			"cancelJob",
			"togglePlayback",
			"cyclePreviewTrack",
			"toggleLoop",
			"toggleMute",
		],
	},
	{
		titleKey: "shortcuts_group_view",
		ids: [
			"openCommandPalette",
			"waveformZoomIn",
			"waveformZoomOut",
			"toggleSidebar",
			"goHome",
			"goStudio",
			"goSettings",
			"openSettings",
		],
	},
];

function formatKeyParts(shortcut: string): string[] {
	const isMac = platform.os === "macos";
	return shortcut.split("+").map((part) => {
		const lower = part.trim().toLowerCase();
		if (lower === "mod") return isMac ? "⌘" : "Ctrl";
		if (lower === "shift") return isMac ? "⇧" : "Shift";
		if (lower === "alt" || lower === "option") return isMac ? "⌥" : "Alt";
		if (lower === "enter" || lower === "return") return isMac ? "↵" : "Enter";
		if (lower === "escape" || lower === "esc") return "Esc";
		if (lower === "space") return "Space";
		return lower.length === 1 ? lower.toUpperCase() : part.toUpperCase();
	});
}

function ShortcutRow(props: { command: CommandDescriptor }) {
	const parts = () =>
		props.command.shortcut ? formatKeyParts(props.command.shortcut) : [];

	return (
		<View class="flex-row items-center justify-between gap-3 py-1.5">
			<Text class="min-w-0 flex-1 truncate text-sm text-popover-foreground">
				{t(props.command.labelKey)}
			</Text>
			<View class="shrink-0 flex-row items-center gap-1">
				<Each of={parts()} key={(part, idx) => `${idx}-${part}`}>
					{(part) => (
						<View class="min-w-6 items-center justify-center rounded-(--radius-inset) border border-border bg-muted px-1.5 py-0.5">
							<Text class="text-xs font-medium tabular-nums text-foreground">
								{part()}
							</Text>
						</View>
					)}
				</Each>
			</View>
		</View>
	);
}

/** Dynamic keyboard shortcuts reference dialog grouped by command category. */
export function ShortcutsDialog(props: ShortcutsDialogProps) {
	const byId = new Map<CommandId, CommandDescriptor>(
		COMMAND_LIST.map((cmd) => [cmd.id, cmd]),
	);

	const groupedCommands = SHORTCUT_GROUPS.map((group) => ({
		titleKey: group.titleKey,
		commands: group.ids
			.map((id) => byId.get(id))
			.filter(
				(cmd): cmd is CommandDescriptor =>
					cmd !== undefined && cmd.shortcut !== null,
			),
	})).filter((group) => group.commands.length > 0);

	return (
		<Dialog
			open={props.open}
			onOpenChange={props.onOpenChange}
			title={t("shortcuts_title")}
			size="md"
			testID="shortcuts-dialog"
			footer={
				<Button
					variant="primary"
					label={t("close")}
					onPress={() => props.onOpenChange(false)}
				/>
			}
		>
			<Scroll class="max-h-96" contentClass="gap-4 pr-1">
				<Each of={groupedCommands} key={(group) => group.titleKey}>
					{(group, index) => (
						<View class="gap-1.5">
							<If when={index() > 0}>
								<Separator class="mb-1" />
							</If>
							<Text class="text-xs font-medium text-muted-foreground">
								{t(group().titleKey)}
							</Text>
							<View class="gap-0.5">
								<Each of={group().commands} key={(cmd) => cmd.id}>
									{(cmd) => <ShortcutRow command={cmd()} />}
								</Each>
							</View>
						</View>
					)}
				</Each>
			</Scroll>
		</Dialog>
	);
}
