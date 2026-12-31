import type { JSX } from "nsh";
import { platform, Text, View } from "nsh";
import type { Align, Placement } from "nsh/base";
import {
	ContextMenu as BaseContextMenu,
	Menu as BaseMenu,
	MenuItem as BaseMenuItem,
	MenuSeparator as BaseMenuSeparator,
	Submenu as BaseSubmenu,
} from "nsh/base";
import type { IconName } from "./Icon";
import { Icon } from "./Icon";
import { MOTION_CLASS } from "./motion";
import {
	cx,
	POPUP_ENDING,
	POPUP_MOTION,
	POPUP_STARTING,
	POPUP_SURFACE,
} from "./tokens";

const MENU_POPUP_CLASS = cx(POPUP_SURFACE, POPUP_MOTION, "min-w-48 p-1");

export interface MenuProps {
	open?: boolean;
	onOpenChange?: (open: boolean) => void;
	placement?: Placement;
	align?: Align;
	offset?: number;
	trigger: JSX.Element;
	children: JSX.Element;
}

/** Triggered dropdown menu wrapping `nsh/base` `Menu` (popup on desktop, sheet on mobile). */
export function Menu(props: MenuProps) {
	return (
		<BaseMenu
			open={props.open}
			onOpenChange={({ open }) => props.onOpenChange?.(open)}
			placement={props.placement ?? "bottom"}
			align={props.align ?? "start"}
			offset={props.offset ?? 4}
			trigger={props.trigger}
			popupClass={MENU_POPUP_CLASS}
			popupStartingClass={POPUP_STARTING}
			popupEndingClass={POPUP_ENDING}
			backdropClass={platform.desktop ? "bg-transparent" : "bg-foreground/30"}
		>
			{props.children}
		</BaseMenu>
	);
}

export interface ContextMenuProps {
	disabled?: boolean;
	trigger: JSX.Element;
	children: JSX.Element;
}

/** Right-click / long-press context menu wrapping `nsh/base` `ContextMenu`. */
export function ContextMenu(props: ContextMenuProps) {
	return (
		<BaseContextMenu
			disabled={props.disabled}
			trigger={props.trigger}
			popupClass={MENU_POPUP_CLASS}
			popupStartingClass={POPUP_STARTING}
			popupEndingClass={POPUP_ENDING}
			backdropClass={platform.desktop ? "bg-transparent" : "bg-foreground/30"}
		>
			{props.children}
		</BaseContextMenu>
	);
}

export interface MenuItemProps {
	label: string;
	icon?: IconName;
	shortcut?: string;
	checked?: boolean;
	destructive?: boolean;
	disabled?: boolean;
	closeOnSelect?: boolean;
	onSelect?: () => void;
}

/** Menu command row wrapping `nsh/base` `MenuItem`. */
export function MenuItem(props: MenuItemProps) {
	return (
		<BaseMenuItem
			checked={props.checked}
			destructive={props.destructive}
			disabled={props.disabled}
			closeOnSelect={props.closeOnSelect}
			onSelect={props.onSelect}
			class={cx(
				"group flex-row items-center gap-2 rounded-(--radius-inset) px-2.5 py-1.5",
				"hover:bg-muted focus:bg-muted active:bg-secondary disabled:opacity-45",
				"data-destructive:hover:bg-destructive/10 data-destructive:focus:bg-destructive/10",
				MOTION_CLASS.row,
			)}
			indicatorClass="size-4 items-center justify-center"
			indicator={
				<If when={props.checked}>
					<Icon name="check" size={14} color="accent-foreground" />
				</If>
			}
		>
			<If when={props.icon}>
				{(icon) => (
					<Icon
						name={icon()}
						size={14}
						color={props.destructive ? "destructive" : "muted-foreground"}
					/>
				)}
			</If>
			<Text
				class={cx(
					"min-w-0 flex-1 truncate text-sm",
					props.destructive ? "text-destructive" : "text-popover-foreground",
				)}
			>
				{props.label}
			</Text>
			<If when={props.shortcut}>
				{(shortcut) => (
					<Text class="text-xs tabular-nums text-muted-foreground">
						{shortcut()}
					</Text>
				)}
			</If>
		</BaseMenuItem>
	);
}

/** Hairline divider between menu groups. */
export function MenuSeparator() {
	return <BaseMenuSeparator class="my-1 h-px bg-border" />;
}

export interface SubmenuProps {
	label: string;
	icon?: IconName;
	backLabel?: string;
	disabled?: boolean;
	children: JSX.Element;
}

/** Cascading nested menu wrapping `nsh/base` `Submenu`. */
export function Submenu(props: SubmenuProps) {
	return (
		<BaseSubmenu
			disabled={props.disabled}
			offset={4}
			trigger={
				<View
					class={cx(
						"flex-row items-center gap-2 rounded-(--radius-inset) px-2.5 py-1.5 hover:bg-muted focus:bg-muted",
						MOTION_CLASS.row,
					)}
				>
					<If when={props.icon}>
						{(icon) => (
							<Icon name={icon()} size={14} color="muted-foreground" />
						)}
					</If>
					<Text class="min-w-0 flex-1 truncate text-sm text-popover-foreground">
						{props.label}
					</Text>
					<Icon name="chevron-right" size={14} color="muted-foreground" />
				</View>
			}
			back={
				<View class="flex-row items-center gap-2 border-b border-border px-2.5 py-2">
					<Icon name="chevron-left" size={14} color="muted-foreground" />
					<Text class="text-sm font-medium text-popover-foreground">
						{props.backLabel ?? props.label}
					</Text>
				</View>
			}
		>
			{props.children}
		</BaseSubmenu>
	);
}
