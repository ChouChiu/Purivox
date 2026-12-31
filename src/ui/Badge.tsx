import { Text, View } from "nsh";
import { cx } from "./tokens";

export type BadgeVariant =
	"neutral" | "primary" | "success" | "warning" | "destructive" | "info";

const BADGE_CLASSES: Record<BadgeVariant, { box: string; text: string }> = {
	neutral: {
		box: "bg-muted border-border",
		text: "text-muted-foreground",
	},
	primary: {
		box: "bg-accent border-primary/25",
		text: "text-accent-foreground",
	},
	success: {
		box: "bg-success/15 border-success/30",
		text: "text-success",
	},
	warning: {
		box: "bg-warning/15 border-warning/30",
		text: "text-warning",
	},
	destructive: {
		box: "bg-destructive/15 border-destructive/30",
		text: "text-destructive",
	},
	info: {
		box: "bg-info/15 border-info/30",
		text: "text-info",
	},
};

export interface BadgeProps {
	label: string;
	variant?: BadgeVariant;
	mono?: boolean;
	class?: string;
}

/** Compact status/count pill. Defaults to neutral; reserve semantic colors for real status. */
export function Badge(props: BadgeProps) {
	const style = () => BADGE_CLASSES[props.variant ?? "neutral"];
	return (
		<View
			class={cx(
				"self-start rounded-(--radius-inset) border px-2 py-0.5",
				style().box,
				props.class,
			)}
		>
			<Text
				class={cx(
					"truncate text-xs font-medium",
					props.mono ? "tabular-nums" : "",
					style().text,
				)}
			>
				{props.label}
			</Text>
		</View>
	);
}
