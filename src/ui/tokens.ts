import type { Tokens } from "nsh";

/** Unified size scale shared by buttons, inputs, selects, and compact table controls. */
export type UiSize = "xs" | "sm" | "md" | "lg";

/** Semantic color token names generated from `theme.json`. */
export type ColorToken = {
	[K in keyof Tokens]: Tokens[K] extends string ? K : never;
}[keyof Tokens];

/** Joins conditional Tailwind class fragments cleanly. */
export function cx(
	...parts: readonly (string | false | null | undefined)[]
): string {
	return parts.filter(Boolean).join(" ");
}

/** Outward keyboard focus ring shared by every focusable control. */
export const FOCUS_RING =
	"focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-1 focus-visible:ring-offset-background";

/** Single popup surface treatment shared by Menu, Popover, Select, and Tooltip. */
export const POPUP_SURFACE =
	"rounded-(--radius) border border-border bg-popover text-popover-foreground shadow-lg";

/** Shared starting/ending transition classes for anchored desktop popups. */
export const POPUP_MOTION =
	"transition duration-200 ease-out motion-reduce:transition-none";
export const POPUP_STARTING = "opacity-0 scale-95 -translate-y-1";
export const POPUP_ENDING =
	"opacity-0 scale-95 -translate-y-1 duration-150 ease-in";

/** Control geometry coupled to `UiSize` so heights, paddings, and text align across controls. */
export const CONTROL_SIZE: Record<
	UiSize,
	{
		height: string;
		square: string;
		paddingX: string;
		text: string;
		gap: string;
		radius: string;
		icon: number;
	}
> = {
	xs: {
		height: "min-h-5 py-0.5",
		square: "size-5",
		paddingX: "px-2",
		text: "text-xs",
		gap: "gap-1",
		radius: "rounded-(--radius-inset)",
		icon: 12,
	},
	sm: {
		height: "min-h-6 py-0.5",
		square: "size-6",
		paddingX: "px-2.5",
		text: "text-xs",
		gap: "gap-1.5",
		radius: "rounded-(--radius-inset)",
		icon: 14,
	},
	md: {
		height: "min-h-8 py-1.5",
		square: "size-8",
		paddingX: "px-3",
		text: "text-sm",
		gap: "gap-2",
		radius: "rounded-(--radius)",
		icon: 16,
	},
	lg: {
		height: "min-h-10 py-2",
		square: "size-10",
		paddingX: "px-4",
		text: "text-sm",
		gap: "gap-2",
		radius: "rounded-(--radius)",
		icon: 18,
	},
};
