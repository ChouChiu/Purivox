import { Slider as BaseSlider } from "nsh/base";
import { MOTION_CLASS } from "./motion";
import { cx, FOCUS_RING } from "./tokens";

export interface SliderProps {
	value: number;
	min?: number;
	max?: number;
	step?: number;
	disabled?: boolean;
	accessibilityLabel: string;
	testID?: string;
	class?: string;
	onChange: (value: number) => void;
	onChangeEnd?: (value: number) => void;
}

/** Styled horizontal slider wrapping `nsh/base` `Slider`. */
export function Slider(props: SliderProps) {
	return (
		<BaseSlider
			value={props.value}
			min={props.min ?? 0}
			max={props.max ?? 100}
			step={props.step ?? 1}
			disabled={props.disabled}
			accessibilityLabel={props.accessibilityLabel}
			testID={props.testID}
			onChange={({ value }) => {
				if (typeof value === "number") props.onChange(value);
			}}
			onChangeEnd={({ value }) => {
				if (typeof value === "number") props.onChangeEnd?.(value);
			}}
			class={cx("w-full px-2 disabled:opacity-45", props.class)}
			trackClass="h-6 w-full justify-center"
			indicatorClass="h-1.5 w-full rounded-full bg-muted"
			rangeClass="rounded-full bg-primary"
			thumbClass={cx(
				"size-4 rounded-full border-2 border-primary bg-primary-foreground shadow-sm hover:scale-110 active:scale-110",
				MOTION_CLASS.thumb,
				FOCUS_RING,
			)}
		/>
	);
}
