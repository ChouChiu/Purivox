import { Text, View } from "nsh";
import type { Placement } from "nsh/base";
import { Tooltip as BaseTooltip } from "nsh/base";
import {
	cx,
	POPUP_ENDING,
	POPUP_MOTION,
	POPUP_STARTING,
	POPUP_SURFACE,
} from "./tokens";

export interface TooltipProps {
	label: string;
	shortcut?: string;
	placement?: Placement;
	delay?: number;
	disabled?: boolean;
}

/**
 * Anchored desktop pointer tooltip wrapping `nsh/base` `Tooltip`.
 * Pass as the `tooltip` prop of a `Button`, `IconButton`, or `View`.
 */
export function Tooltip(props: TooltipProps) {
	return (
		<BaseTooltip
			placement={props.placement ?? "top"}
			delay={props.delay ?? 450}
			disabled={props.disabled}
			class={cx(
				POPUP_SURFACE,
				POPUP_MOTION,
				"flex-row items-center gap-2 px-2.5 py-1",
			)}
			startingClass={POPUP_STARTING}
			endingClass={POPUP_ENDING}
		>
			<Text class="text-xs text-popover-foreground">{props.label}</Text>
			<If when={props.shortcut}>
				{(shortcut) => (
					<View class="rounded-(--radius-inset) bg-muted px-1.5 py-0.5">
						<Text class="text-xs tabular-nums text-muted-foreground">
							{shortcut()}
						</Text>
					</View>
				)}
			</If>
		</BaseTooltip>
	);
}
