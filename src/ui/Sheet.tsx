import type { JSX } from "nsh";
import { Text, View } from "nsh";
import type { Placement } from "nsh/base";
import { Sheet as BaseSheet } from "nsh/base";
import { IconButton } from "./Button";
import { cx } from "./tokens";

export interface SheetProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	title: string;
	closeLabel?: string;
	side?: Placement;
	children: JSX.Element;
	footer?: JSX.Element;
	popupClass?: string;
}

/** Edge panel wrapping `nsh/base` `Sheet` for narrow-window drawers and auxiliary inspectors. */
export function Sheet(props: SheetProps) {
	return (
		<BaseSheet
			open={props.open}
			onOpenChange={({ open }) => props.onOpenChange(open)}
			side={props.side ?? "right"}
			accessibilityLabel={props.title}
			backdropClass="bg-foreground/35"
			popupClass={cx(
				"w-80 max-w-full border-border bg-popover text-popover-foreground shadow-lg",
				props.side === "left" ? "border-r" : "border-l",
				props.popupClass,
			)}
			footer={props.footer}
			footerClass="flex-row items-center justify-end gap-2 border-t border-border px-4 py-3"
		>
			<View class="flex-row items-center justify-between border-b border-border ps-4 pe-3 py-3">
				{/* biome-ignore lint/a11y/useValidAriaRole: NSH uses AccessibilityRole "header" for sheet titles */}
				<Text
					role="header"
					class="text-sm font-semibold text-popover-foreground"
				>
					{props.title}
				</Text>
				<IconButton
					icon="x"
					size="sm"
					accessibilityLabel={props.closeLabel ?? "Close"}
					onPress={() => props.onOpenChange(false)}
				/>
			</View>
			<View class="flex-1 p-4">{props.children}</View>
		</BaseSheet>
	);
}
