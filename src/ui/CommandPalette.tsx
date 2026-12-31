import {
	cleanup,
	createMotion,
	effect,
	platform,
	reduceMotion,
	signal,
	Text,
	View,
} from "nsh";
import { Dialog as BaseDialog, Command, type CommandItem } from "nsh/base";
import type { IconName } from "./Icon";
import { Icon } from "./Icon";
import {
	MOTION_CLASS,
	MOTION_DISTANCE,
	MOTION_DURATION,
	MOTION_SCALE,
} from "./motion";
import { cx } from "./tokens";

export type CommandPaletteItem = CommandItem;

export interface CommandPaletteProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	items: CommandItem[];
	iconsById?: Record<string, IconName>;
	placeholder: string;
	emptyText: string;
	hintText?: string;
	accessibilityLabel: string;
	testID?: string;
	onSelect: (id: string) => void;
}

/**
 * Centered keyboard-first command palette wrapping `nsh/base` `Dialog` + `Command`.
 * Supports native incremental filtering, section headers, leading icons, and shortcut pills.
 */
export function CommandPalette(props: CommandPaletteProps) {
	const query = signal("");
	const motion = createMotion();
	cleanup(() => motion.stop());

	effect(() => {
		if (!props.open) return;
		query.set("");
		if (reduceMotion()) return;
		void motion.play({
			duration: MOTION_DURATION.base,
			easing: "easeOut",
			keyframes: {
				opacity: [0, 1],
				translateY: [MOTION_DISTANCE.popup, 0],
				scale: [MOTION_SCALE.press, 1],
			},
		});
	});

	return (
		<BaseDialog
			open={props.open}
			onOpenChange={({ open }) => props.onOpenChange(open)}
			closeOnEscape
			closeOnBackdropPress
			accessibilityLabel={props.accessibilityLabel}
			animation={reduceMotion() ? "none" : "fade"}
			testID={props.testID}
			style={motion.style}
			backdropClass={platform.desktop ? "bg-transparent" : "bg-foreground/40"}
			class="m-auto w-150 max-w-full overflow-hidden rounded-(--radius-lg) border border-border bg-popover p-0 text-popover-foreground shadow-lg"
		>
			<Command
				items={props.items}
				query={query()}
				onQueryChange={({ query: next }) => query.set(next)}
				placeholder={props.placeholder}
				autoFocus
				separator
				accessibilityLabel={props.accessibilityLabel}
				onSelect={({ id }) => {
					props.onOpenChange(false);
					props.onSelect(id);
				}}
				onCancel={() => props.onOpenChange(false)}
				searchPrefix={<Icon name="search" size={16} color="muted-foreground" />}
				searchBarClass="flex-row items-center gap-2.5 border-b border-border px-3.5 py-2.5"
				searchClass="min-w-0 flex-1 bg-transparent text-sm text-popover-foreground placeholder:text-muted-foreground"
				listClass="max-h-80 p-1.5"
				groupClass="px-2.5 pt-2 pb-1 text-xs font-medium text-muted-foreground"
				separatorClass="my-1 h-px bg-border"
				itemClass={cx(
					"group flex-row items-center justify-between gap-2.5 rounded-(--radius) px-2.5 py-2 text-sm text-popover-foreground",
					"hover:bg-muted focus:bg-accent focus:text-accent-foreground disabled:opacity-45",
					MOTION_CLASS.row,
				)}
				renderItem={(entry) => {
					const iconName = props.iconsById?.[entry.id];
					return (
						<View class="min-w-0 flex-1 flex-row items-center justify-between gap-2.5">
							<View class="min-w-0 flex-1 flex-row items-center gap-2">
								<If when={iconName}>
									{(icon) => (
										<Icon name={icon()} size={15} color="muted-foreground" />
									)}
								</If>
								<Text class="min-w-0 flex-1 truncate text-sm text-popover-foreground group-focus:text-accent-foreground">
									{entry.label}
								</Text>
								<If when={entry.checked}>
									<Icon name="check" size={14} color="primary" />
								</If>
							</View>
							<If when={entry.shortcutLabel}>
								{(shortcut) => (
									<View class="shrink-0 rounded-(--radius-inset) border border-border bg-muted px-1.5 py-0.5">
										<Text class="text-xs font-medium tabular-nums text-muted-foreground">
											{shortcut()}
										</Text>
									</View>
								)}
							</If>
						</View>
					);
				}}
				empty={
					<View class="items-center justify-center py-8">
						<Text class="text-xs text-muted-foreground">{props.emptyText}</Text>
					</View>
				}
				footer={
					<If when={props.hintText}>
						{(hint) => (
							<View class="border-t border-border bg-muted/40 px-3.5 py-2">
								<Text class="text-xs text-muted-foreground">{hint()}</Text>
							</View>
						)}
					</If>
				}
			/>
		</BaseDialog>
	);
}
