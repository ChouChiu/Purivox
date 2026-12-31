import type { JSX } from "nsh";
import {
	cleanup,
	createMotion,
	effect,
	platform,
	reduceMotion,
	Text,
	View,
} from "nsh";
import { AlertDialog, Dialog as BaseDialog } from "nsh/base";
import { MOTION_DISTANCE, MOTION_DURATION, MOTION_SCALE } from "./motion";
import { cx } from "./tokens";

export interface DialogProps {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	onCancel?: () => void;
	title: string;
	description?: string;
	closeOnEscape?: boolean;
	closeOnBackdropPress?: boolean;
	/** Width preset: `"md"` (440pt, forms) or `"lg"` (640pt, fetch/search modal). */
	size?: "md" | "lg";
	testID?: string;
	children: JSX.Element;
	footer?: JSX.Element;
}

/**
 * Titled modal dialog wrapping `nsh/base` `Dialog`.
 * On desktop, uses a transparent backdrop + crisp border and shadow per NSH Design Guides.
 */
export function Dialog(props: DialogProps) {
	const widthClass = () => (props.size === "lg" ? "w-160" : "w-110");
	const motion = createMotion();
	cleanup(() => motion.stop());

	effect(() => {
		if (!props.open || reduceMotion()) return;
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
			onCancel={props.onCancel}
			closeOnEscape={props.closeOnEscape ?? true}
			closeOnBackdropPress={props.closeOnBackdropPress ?? true}
			accessibilityLabel={props.title}
			accessibilityDescription={props.description}
			animation={reduceMotion() ? "none" : "fade"}
			testID={props.testID}
			style={motion.style}
			backdropClass={platform.desktop ? "bg-transparent" : "bg-foreground/40"}
			class={cx(
				"m-auto max-w-full gap-4 rounded-(--radius-lg) border border-border bg-popover p-5 text-popover-foreground shadow-lg",
				widthClass(),
			)}
		>
			<View class="gap-1">
				{/* biome-ignore lint/a11y/useValidAriaRole: NSH uses AccessibilityRole "header" for dialog titles */}
				<Text
					role="header"
					class="text-base font-semibold text-popover-foreground"
				>
					{props.title}
				</Text>
				<If when={props.description}>
					{(desc) => (
						<Text class="text-xs text-muted-foreground">{desc()}</Text>
					)}
				</If>
			</View>
			<View class="gap-3">{props.children}</View>
			<If when={props.footer}>
				{(footer) => (
					<View class="flex-row items-center justify-end gap-2 pt-1">
						{footer()}
					</View>
				)}
			</If>
		</BaseDialog>
	);
}

export interface ConfirmOptions {
	title: string;
	description?: string;
	confirmLabel: string;
	cancelLabel: string;
	destructive?: boolean;
}

/** System alert confirmation wrapping `nsh/base` `AlertDialog.show`. */
export async function confirmAlert(options: ConfirmOptions): Promise<boolean> {
	const { action } = await AlertDialog.show({
		title: options.title,
		description: options.description,
		actions: [
			{ id: "cancel", label: options.cancelLabel, role: "cancel" },
			{
				id: "confirm",
				label: options.confirmLabel,
				role: options.destructive ? "destructive" : "default",
			},
		],
	});
	return action === "confirm";
}
