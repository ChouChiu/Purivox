import type { JSX, StyleProp, ViewStyle } from "nsh";
import { Text } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Spinner } from "./Feedback";
import type { IconName } from "./Icon";
import { Icon } from "./Icon";
import { MOTION_CLASS } from "./motion";
import type { ColorToken, UiSize } from "./tokens";
import { CONTROL_SIZE, cx, FOCUS_RING } from "./tokens";

export type ButtonVariant =
	| "primary"
	| "secondary"
	| "subtle"
	| "outline"
	| "ghost"
	| "destructive"
	| "nav";

const VARIANT_CLASSES: Record<
	ButtonVariant,
	{ container: string; text: string; icon: ColorToken }
> = {
	primary: {
		container:
			"bg-primary hover:bg-primary-hover active:bg-primary-active selected:bg-primary-active",
		text: "text-primary-foreground",
		icon: "primary-foreground",
	},
	secondary: {
		container:
			"bg-secondary hover:bg-secondary-hover active:bg-secondary-active selected:bg-accent",
		text: "text-secondary-foreground",
		icon: "secondary-foreground",
	},
	subtle: {
		container:
			"border border-border bg-muted hover:bg-secondary active:bg-secondary-active selected:bg-accent",
		text: "text-foreground",
		icon: "foreground",
	},
	outline: {
		container:
			"border border-border bg-card hover:bg-muted active:bg-secondary selected:bg-accent selected:border-primary/40",
		text: "text-foreground",
		icon: "foreground",
	},
	ghost: {
		container:
			"bg-transparent hover:bg-muted active:bg-secondary selected:bg-accent",
		text: "text-foreground",
		icon: "foreground",
	},
	destructive: {
		container:
			"bg-destructive hover:bg-destructive-hover active:bg-destructive-active",
		text: "text-destructive-foreground",
		icon: "destructive-foreground",
	},
	nav: {
		container:
			"bg-transparent hover:bg-muted/80 active:bg-secondary selected:bg-accent",
		text: "text-sidebar-foreground",
		icon: "sidebar-foreground",
	},
};

export interface ButtonProps {
	/** Semantic button treatment (default `"secondary"`). Reserve `"primary"` for the single default commit. */
	variant?: ButtonVariant;
	/** Unified control size (default `"md"`). */
	size?: UiSize;
	/** Leading Lucide icon name. */
	icon?: IconName;
	/** Trailing Lucide icon name. */
	trailingIcon?: IconName;
	/** Button label text. */
	label?: string;
	/** Optional custom children when label alone is not enough. */
	children?: JSX.Element;
	disabled?: boolean;
	loading?: boolean;
	selected?: boolean;
	expanded?: boolean;
	hasPopup?: boolean;
	accessibilityLabel?: string;
	accessibilityHint?: string;
	tooltip?: JSX.Element;
	testID?: string;
	class?: string;
	style?: StyleProp<ViewStyle>;
	onPress?: () => void;
}

/** Styled button wrapping `nsh/base` `Button` with token states, press settle, and keyboard focus ring. */
export function Button(props: ButtonProps) {
	const variant = () => VARIANT_CLASSES[props.variant ?? "secondary"];
	const size = () => CONTROL_SIZE[props.size ?? "md"];
	const isDisabled = () => Boolean(props.disabled || props.loading);
	const isSelectedNav = () =>
		props.variant === "nav" && Boolean(props.selected);
	const textClass = () =>
		isSelectedNav() ? "text-accent-foreground" : variant().text;
	const iconColor = (): ColorToken =>
		isSelectedNav() ? "accent-foreground" : variant().icon;

	return (
		<BaseButton
			disabled={isDisabled()}
			busy={Boolean(props.loading)}
			selected={props.selected}
			expanded={props.expanded}
			hasPopup={props.hasPopup}
			accessibilityLabel={props.accessibilityLabel ?? props.label}
			accessibilityHint={props.accessibilityHint}
			tooltip={props.tooltip}
			testID={props.testID}
			style={props.style}
			onPress={props.onPress}
			class={cx(
				"flex-row items-center justify-center",
				size().height,
				size().paddingX,
				size().gap,
				size().radius,
				variant().container,
				MOTION_CLASS.button,
				FOCUS_RING,
				"disabled:opacity-45",
				props.loading ? "opacity-75" : "",
				props.class,
			)}
		>
			<If when={props.loading}>
				<Spinner size={size().icon} color={iconColor()} />
			</If>
			<If when={!props.loading ? props.icon : undefined}>
				{(icon) => (
					<Icon name={icon()} size={size().icon} color={iconColor()} />
				)}
			</If>
			<If when={props.label}>
				{(label) => (
					<Text class={cx("font-medium", size().text, textClass())}>
						{label()}
					</Text>
				)}
			</If>
			{props.children}
			<If when={props.trailingIcon}>
				{(icon) => (
					<Icon name={icon()} size={size().icon} color={iconColor()} />
				)}
			</If>
		</BaseButton>
	);
}

export interface IconButtonProps {
	icon: IconName;
	/** Required accessible name for icon-only buttons. */
	accessibilityLabel: string;
	variant?: ButtonVariant;
	size?: UiSize;
	disabled?: boolean;
	loading?: boolean;
	selected?: boolean;
	expanded?: boolean;
	hasPopup?: boolean;
	tooltip?: JSX.Element;
	testID?: string;
	class?: string;
	style?: StyleProp<ViewStyle>;
	onPress?: () => void;
}

/** Square icon-only button wrapping `nsh/base` `Button`. */
export function IconButton(props: IconButtonProps) {
	const variant = () => VARIANT_CLASSES[props.variant ?? "ghost"];
	const size = () => CONTROL_SIZE[props.size ?? "md"];
	const isDisabled = () => Boolean(props.disabled || props.loading);
	const isSelectedNav = () =>
		props.variant === "nav" && Boolean(props.selected);
	const iconColor = (): ColorToken =>
		isSelectedNav() ? "accent-foreground" : variant().icon;

	return (
		<BaseButton
			disabled={isDisabled()}
			busy={Boolean(props.loading)}
			selected={props.selected}
			expanded={props.expanded}
			hasPopup={props.hasPopup}
			accessibilityLabel={props.accessibilityLabel}
			tooltip={props.tooltip}
			testID={props.testID}
			style={props.style}
			onPress={props.onPress}
			class={cx(
				"items-center justify-center shrink-0",
				size().square,
				size().radius,
				variant().container,
				MOTION_CLASS.iconButton,
				FOCUS_RING,
				"disabled:opacity-45",
				props.loading ? "opacity-75" : "",
				props.class,
			)}
		>
			<If
				when={props.loading}
				else={<Icon name={props.icon} size={size().icon} color={iconColor()} />}
			>
				<Spinner size={size().icon} color={iconColor()} />
			</If>
		</BaseButton>
	);
}
