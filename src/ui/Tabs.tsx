import { Text, View } from "nsh";
import { Tab as BaseTab, Tabs as BaseTabs } from "nsh/base";
import type { IconName } from "./Icon";
import { Icon } from "./Icon";
import { MOTION_CLASS } from "./motion";
import type { UiSize } from "./tokens";
import { cx, FOCUS_RING } from "./tokens";

export interface TabOption<T extends string = string> {
	value: T;
	label: string;
	icon?: IconName;
	/** When true, renders only the icon and uses `label` as `accessibilityLabel`. */
	iconOnly?: boolean;
	badge?: string;
	disabled?: boolean;
}

export interface TabsProps<T extends string = string> {
	items: readonly TabOption<T>[];
	value: T;
	accessibilityLabel?: string;
	testID?: string;
	class?: string;
	onChange: (value: T) => void;
}

/** Horizontal underline tabs wrapping `nsh/base` `Tabs` with a native sliding indicator. */
export function Tabs<T extends string = string>(props: TabsProps<T>) {
	return (
		<BaseTabs
			orientation="horizontal"
			accessibilityLabel={props.accessibilityLabel}
			testID={props.testID}
			indicatorClass="bottom-0 h-0.5 rounded-full bg-primary"
			class={cx(
				"flex-row items-center gap-1 border-b border-border",
				props.class,
			)}
		>
			<Each of={props.items} key={(item) => item.value}>
				{(item) => {
					const active = () => props.value === item().value;
					return (
						<BaseTab
							selected={active()}
							disabled={item().disabled}
							onPress={() => props.onChange(item().value)}
							class={cx(
								"group flex-row items-center gap-1.5 rounded-t-(--radius-inset) px-3 py-2 hover:bg-muted/60 disabled:opacity-45",
								MOTION_CLASS.hover,
								FOCUS_RING,
							)}
						>
							<If when={item().icon}>
								{(icon) => (
									<Icon
										name={icon()}
										size={14}
										color={active() ? "foreground" : "muted-foreground"}
									/>
								)}
							</If>
							<Text
								class={cx(
									"text-sm",
									active()
										? "font-medium text-foreground"
										: "text-muted-foreground",
								)}
							>
								{item().label}
							</Text>
							<If when={item().badge}>
								{(badge) => (
									<View
										class={cx(
											"rounded-full px-1.5 py-0.5",
											active() ? "bg-primary/15" : "bg-muted",
											MOTION_CLASS.hover,
										)}
									>
										<Text
											class={cx(
												"text-xs tabular-nums",
												active()
													? "font-medium text-primary"
													: "text-muted-foreground",
											)}
										>
											{badge()}
										</Text>
									</View>
								)}
							</If>
						</BaseTab>
					);
				}}
			</Each>
		</BaseTabs>
	);
}

export interface SegmentedControlProps<T extends string = string> {
	items: readonly TabOption<T>[];
	value: T;
	size?: Extract<UiSize, "sm" | "md">;
	fullWidth?: boolean;
	bordered?: boolean;
	disabled?: boolean;
	accessibilityLabel?: string;
	testID?: string;
	class?: string;
	onChange: (value: T) => void;
}

/**
 * Single-choice segmented pill bar wrapping `nsh/base` `Tabs` with a concentric
 * sliding pill indicator (`inner radius = radius-inset` inside `radius` container).
 */
export function SegmentedControl<T extends string = string>(
	props: SegmentedControlProps<T>,
) {
	const compact = () => props.size === "sm";
	return (
		<BaseTabs
			orientation="horizontal"
			accessibilityLabel={props.accessibilityLabel}
			testID={props.testID}
			indicatorClass="inset-y-1 rounded-(--radius-inset) bg-card shadow-sm"
			class={cx(
				"flex-row items-center rounded-(--radius) bg-muted p-1",
				props.bordered ? "border border-border" : "",
				props.fullWidth ? "w-full" : "self-start",
				props.disabled ? "opacity-50" : "",
				props.class,
			)}
		>
			<Each of={props.items} key={(item) => item.value}>
				{(item) => {
					const active = () => props.value === item().value;
					return (
						<BaseTab
							selected={active()}
							disabled={Boolean(props.disabled || item().disabled)}
							accessibilityLabel={item().label}
							onPress={() => props.onChange(item().value)}
							class={cx(
								"flex-row items-center justify-center gap-1.5 rounded-(--radius-inset)",
								props.fullWidth ? "flex-1" : "",
								item().iconOnly
									? compact()
										? "min-h-6 px-2 py-0.5"
										: "min-h-7 px-2.5 py-1"
									: compact()
										? "min-h-6 px-2.5 py-0.5"
										: "min-h-7 px-3 py-1",
								MOTION_CLASS.hover,
								FOCUS_RING,
							)}
						>
							<If when={item().icon}>
								{(icon) => (
									<Icon
										name={icon()}
										size={compact() ? 13 : 14}
										color={active() ? "foreground" : "muted-foreground"}
									/>
								)}
							</If>
							<If when={!item().iconOnly}>
								<Text
									class={cx(
										"truncate",
										compact() ? "text-xs" : "text-sm",
										active()
											? "font-medium text-foreground"
											: "text-muted-foreground",
									)}
								>
									{item().label}
								</Text>
							</If>
						</BaseTab>
					);
				}}
			</Each>
		</BaseTabs>
	);
}
