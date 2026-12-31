import type { JSX } from "nsh";
import type { Align, Placement } from "nsh/base";
import { Popover as BasePopover } from "nsh/base";
import {
	cx,
	POPUP_ENDING,
	POPUP_MOTION,
	POPUP_STARTING,
	POPUP_SURFACE,
} from "./tokens";

export interface PopoverProps {
	open?: boolean;
	onOpenChange?: (open: boolean) => void;
	placement?: Placement;
	align?: Align;
	offset?: number;
	trigger: JSX.Element;
	children: JSX.Element;
	popupClass?: string;
}

/** Anchored popover wrapping `nsh/base` `Popover` with the shared popup surface and motion. */
export function Popover(props: PopoverProps) {
	return (
		<BasePopover
			open={props.open}
			onOpenChange={({ open }) => props.onOpenChange?.(open)}
			placement={props.placement ?? "bottom"}
			align={props.align ?? "center"}
			offset={props.offset ?? 6}
			trigger={props.trigger}
			popupClass={cx(POPUP_SURFACE, POPUP_MOTION, "p-3", props.popupClass)}
			popupStartingClass={POPUP_STARTING}
			popupEndingClass={POPUP_ENDING}
		>
			{props.children}
		</BasePopover>
	);
}
