import type { JSX } from "nsh";
import { ResizablePanel, ResizablePanelGroup } from "nsh/base";
import { cx } from "./tokens";

export interface SplitPaneGroupProps {
	axis?: "horizontal" | "vertical";
	disabled?: boolean;
	handleAccessibilityLabel?: string;
	class?: string;
	testID?: string;
	onResize?: (sizes: number[]) => void;
	children?: JSX.Element;
}

/**
 * Styled split-pane container wrapping `nsh/base` `ResizablePanelGroup`.
 * Uses 4pt Tailwind tokens for handle lines and grip pills (zero arbitrary point literals).
 */
export function SplitPaneGroup(props: SplitPaneGroupProps) {
	return (
		<ResizablePanelGroup
			axis={props.axis ?? "horizontal"}
			disabled={props.disabled}
			handleAccessibilityLabel={props.handleAccessibilityLabel}
			testID={props.testID}
			onResize={({ sizes }) => props.onResize?.(sizes)}
			handleClass="w-1 rounded-full bg-border/80 group-hover:bg-primary/60 group-active:bg-primary transition-colors duration-100 motion-reduce:transition-none"
			handleThumbClass="h-6 w-1 rounded-full bg-muted-foreground opacity-0 group-hover:opacity-60 group-active:opacity-100 transition-opacity duration-100 motion-reduce:transition-none"
			class={cx("min-h-0 min-w-0 flex-1", props.class)}
		>
			{props.children}
		</ResizablePanelGroup>
	);
}

export interface SplitPaneProps {
	size?: number | null;
	minSize?: number;
	maxSize?: number | null;
	fixed?: boolean;
	visible?: boolean;
	class?: string;
	testID?: string;
	onResize?: (size: number) => void;
	children?: JSX.Element;
}

/** Child panel of a `SplitPaneGroup` wrapping `nsh/base` `ResizablePanel`. */
export function SplitPane(props: SplitPaneProps) {
	return (
		<ResizablePanel
			size={props.size}
			minSize={props.minSize}
			maxSize={props.maxSize}
			fixed={props.fixed}
			visible={props.visible}
			testID={props.testID}
			onResize={({ size }) => props.onResize?.(size)}
			class={cx("min-h-0 min-w-0", props.class)}
		>
			{props.children}
		</ResizablePanel>
	);
}
