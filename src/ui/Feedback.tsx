import type { JSX } from "nsh";
import { cleanup, createMotion, reduceMotion, Text, View } from "nsh";
import type { IconName } from "./Icon";
import { Icon } from "./Icon";
import { MOTION_DISTANCE, MOTION_DURATION } from "./motion";
import type { ColorToken } from "./tokens";
import { cx } from "./tokens";

export interface SeparatorProps {
	/** Direction of the hairline (default `"horizontal"`). */
	orientation?: "horizontal" | "vertical";
	/** Additional layout classes. */
	class?: string;
}

/** Single-point hairline boundary between adjacent regions. */
export function Separator(props: SeparatorProps) {
	const vertical = () => props.orientation === "vertical";
	return (
		<View
			accessibilityElementsHidden
			class={cx(
				"shrink-0 bg-border",
				vertical() ? "w-px self-stretch" : "h-px w-full",
				props.class,
			)}
		/>
	);
}

export interface SpinnerProps {
	/** Dimension in points (default 16). */
	size?: number;
	/** Semantic color token (default `"muted-foreground"`). */
	color?: ColorToken;
	/** Screen-reader label when shown standalone. */
	accessibilityLabel?: string;
	class?: string;
}

/** Lightweight loading indicator built on the Lucide loader icon with native rotation. */
export function Spinner(props: SpinnerProps) {
	const motion = createMotion(reduceMotion() ? undefined : { enter: "spin" });
	cleanup(() => motion.stop());
	return (
		<View
			accessibilityLabel={props.accessibilityLabel}
			style={motion.style}
			class={cx("items-center justify-center", props.class)}
		>
			<Icon
				name="loader"
				size={props.size ?? 16}
				color={props.color ?? "muted-foreground"}
			/>
		</View>
	);
}

export interface SkeletonProps {
	/** Layout sizing classes (e.g. `"h-4 w-40"`). */
	class?: string;
}

/** Content placeholder while async data is genuinely loading. */
export function Skeleton(props: SkeletonProps) {
	const motion = createMotion(reduceMotion() ? undefined : { enter: "glow" });
	cleanup(() => motion.stop());
	return (
		<View
			accessibilityElementsHidden
			style={motion.style}
			class={cx("rounded-(--radius) bg-muted", props.class)}
		/>
	);
}

export type AlertVariant = "info" | "success" | "warning" | "destructive";

const ALERT_META: Record<
	AlertVariant,
	{ box: string; icon: IconName; iconColor: ColorToken; title: string }
> = {
	info: {
		box: "border-info/30 bg-info/10",
		icon: "info",
		iconColor: "info",
		title: "text-foreground",
	},
	success: {
		box: "border-success/30 bg-success/10",
		icon: "check-circle",
		iconColor: "success",
		title: "text-foreground",
	},
	warning: {
		box: "border-warning/30 bg-warning/10",
		icon: "alert-triangle",
		iconColor: "warning",
		title: "text-foreground",
	},
	destructive: {
		box: "border-destructive/30 bg-destructive/10",
		icon: "alert-circle",
		iconColor: "destructive",
		title: "text-destructive",
	},
};

export interface AlertProps {
	variant?: AlertVariant;
	title?: string;
	description: string;
	action?: JSX.Element;
	class?: string;
}

/** Inline status callout reserved for exceptional conditions or recovery guidance. */
export function Alert(props: AlertProps) {
	const meta = () => ALERT_META[props.variant ?? "info"];
	const motion = createMotion(
		reduceMotion()
			? undefined
			: {
					initial: { opacity: 0, translateY: MOTION_DISTANCE.nudge },
					enter: {
						duration: MOTION_DURATION.fast,
						easing: "easeOut",
						keyframes: {
							opacity: [0, 1],
							translateY: [MOTION_DISTANCE.nudge, 0],
						},
					},
				},
	);
	cleanup(() => motion.stop());

	return (
		<View
			role="alert"
			style={motion.style}
			class={cx(
				"flex-row items-start gap-3 rounded-(--radius) border px-3.5 py-2.5",
				meta().box,
				props.class,
			)}
		>
			<View class="pt-0.5">
				<Icon name={meta().icon} size={16} color={meta().iconColor} />
			</View>
			<View class="min-w-0 flex-1 gap-0.5">
				<If when={props.title}>
					{(title) => (
						<Text class={cx("text-sm font-medium", meta().title)}>
							{title()}
						</Text>
					)}
				</If>
				<View selectable>
					<Text class="select-text text-xs text-muted-foreground">
						{props.description}
					</Text>
				</View>
			</View>
			<If when={props.action}>
				{(action) => <View class="shrink-0">{action()}</View>}
			</If>
		</View>
	);
}
