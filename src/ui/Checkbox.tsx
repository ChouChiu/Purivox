import { cleanup, createMotion, effect, reduceMotion, Text, View } from "nsh";
import { Checkbox as BaseCheckbox } from "nsh/base";
import { Icon } from "./Icon";
import { MOTION_CLASS, MOTION_SPRING } from "./motion";
import { cx, FOCUS_RING } from "./tokens";

export interface CheckboxProps {
	checked?: boolean;
	indeterminate?: boolean;
	disabled?: boolean;
	invalid?: boolean;
	label?: string;
	accessibilityLabel?: string;
	testID?: string;
	class?: string;
	onChange?: (checked: boolean) => void;
}

/** Styled checkbox wrapping `nsh/base` `Checkbox` with Lucide check/minus indicators. */
export function Checkbox(props: CheckboxProps) {
	const popMotion = createMotion();
	cleanup(() => popMotion.stop());
	let lastActive: boolean | null = null;

	effect(() => {
		const active = Boolean(props.indeterminate || props.checked);
		if (lastActive === null) {
			lastActive = active;
			return;
		}
		if (lastActive === active) return;
		lastActive = active;
		if (!active || reduceMotion()) return;
		void popMotion.play({
			spring: MOTION_SPRING.pop,
			keyframes: {
				scale: [0.55, 1],
				opacity: [0.3, 1],
			},
		});
	});

	return (
		<BaseCheckbox
			checked={props.checked}
			indeterminate={props.indeterminate}
			disabled={props.disabled}
			invalid={props.invalid}
			accessibilityLabel={props.accessibilityLabel ?? props.label}
			testID={props.testID}
			onChange={({ checked }) => props.onChange?.(checked)}
			class={cx(
				"flex-row items-center gap-2 disabled:opacity-45",
				FOCUS_RING,
				props.class,
			)}
			indicatorClass={cx(
				"size-4 shrink-0 items-center justify-center rounded-(--radius-inset) border border-input bg-card",
				"checked:border-primary checked:bg-primary",
				"indeterminate:border-primary indeterminate:bg-primary",
				MOTION_CLASS.hover,
			)}
			indicator={
				<If when={props.indeterminate || props.checked}>
					<View style={popMotion.style} class="items-center justify-center">
						<Icon
							name={props.indeterminate ? "minus" : "check"}
							size={12}
							color="primary-foreground"
						/>
					</View>
				</If>
			}
		>
			<If when={props.label}>
				{(label) => <Text class="text-sm text-foreground">{label()}</Text>}
			</If>
		</BaseCheckbox>
	);
}
