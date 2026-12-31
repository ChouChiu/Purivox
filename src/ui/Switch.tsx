import { Text } from "nsh";
import { Switch as BaseSwitch } from "nsh/base";
import { MOTION_CLASS } from "./motion";
import { cx, FOCUS_RING } from "./tokens";

export interface SwitchProps {
	checked: boolean;
	disabled?: boolean;
	label?: string;
	accessibilityLabel?: string;
	testID?: string;
	class?: string;
	onChange: (checked: boolean) => void;
}

/** Immediate-effect toggle wrapping `nsh/base` `Switch` with styled track and thumb. */
export function Switch(props: SwitchProps) {
	return (
		<BaseSwitch
			checked={props.checked}
			disabled={props.disabled}
			accessibilityLabel={props.accessibilityLabel ?? props.label}
			testID={props.testID}
			onChange={({ checked }) => props.onChange(checked)}
			class={cx(
				"flex-row items-center gap-2.5 disabled:opacity-45",
				FOCUS_RING,
				props.class,
			)}
			trackClass={cx(
				"w-10 shrink-0 rounded-full border border-input bg-muted p-0.5 checked:border-primary checked:bg-primary",
				MOTION_CLASS.hover,
			)}
			thumbClass={cx(
				"size-4 rounded-full bg-foreground/85 shadow-sm checked:translate-x-4 checked:bg-primary-foreground",
				MOTION_CLASS.thumb,
			)}
		>
			<If when={props.label}>
				{(label) => <Text class="text-sm text-foreground">{label()}</Text>}
			</If>
		</BaseSwitch>
	);
}
