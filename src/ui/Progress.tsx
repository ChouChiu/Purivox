import { Progress as BaseProgress } from "nsh/base";
import { cx } from "./tokens";

export interface ProgressProps {
	/** 0..100 percentage when determinate. */
	value?: number;
	indeterminate?: boolean;
	accessibilityLabel?: string;
	class?: string;
}

/** Linear progress bar wrapping `nsh/base` `Progress`. */
export function Progress(props: ProgressProps) {
	return (
		<BaseProgress
			value={props.value ?? 0}
			indeterminate={props.indeterminate}
			accessibilityLabel={props.accessibilityLabel}
			class={cx("w-full", props.class)}
			trackClass="h-1.5 w-full overflow-hidden rounded-full bg-muted"
			indicatorClass={cx(
				"h-full rounded-full bg-primary transition-all duration-150 ease-out motion-reduce:transition-none",
				props.indeterminate ? "w-1/3" : "",
			)}
		/>
	);
}
