import { cleanup, keymap } from "nsh";
import { COMMAND_LIST, runCommand } from "../shared/commands";

/**
 * Registers all window-level keyboard shortcuts from the single command
 * registry (`src/shared/commands.ts`). Call once inside the mounted `AppShell`
 * component body so NSH disposes every binding when the window unmounts.
 */
export function bindWindowShortcuts(): void {
	const stops: (() => void)[] = [];
	for (const cmd of COMMAND_LIST) {
		if (!cmd.shortcut) continue;
		const id = cmd.id;
		const hasModifier = cmd.shortcut.includes("+");
		const isFunctionOrNavKey =
			/^f\d+$/i.test(cmd.shortcut) || cmd.shortcut === "escape";
		const options =
			!hasModifier && !isFunctionOrNavKey
				? { when: "notEditing" as const }
				: undefined;
		stops.push(
			keymap.bind(
				cmd.shortcut,
				() => {
					runCommand(id);
				},
				options,
			),
		);
	}
	cleanup(() => {
		for (const stop of stops) stop();
	});
}
