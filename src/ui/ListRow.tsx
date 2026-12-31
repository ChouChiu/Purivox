import type { JSX } from "nsh";
import { cleanup, createMotion, effect, reduceMotion, Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import type { IconName } from "./Icon";
import { Icon } from "./Icon";
import { MOTION_CLASS, MOTION_SPRING } from "./motion";
import { cx, FOCUS_RING } from "./tokens";

export interface ListRowProps {
	title: string;
	subtitle?: string;
	icon?: IconName;
	/** Renders an integrated selection checkbox inside the row's hit & highlight area. */
	checkable?: boolean;
	selected?: boolean;
	disabled?: boolean;
	trailing?: JSX.Element;
	accessibilityLabel?: string;
	testID?: string;
	class?: string;
	onPress?: () => void;
}

/**
 * Standardized interactive row with fixed icon/label/trailing alignment spines.
 * Deepens its background on press rather than scaling.
 */
export function ListRow(props: ListRowProps) {
	const selected = () => Boolean(props.selected);
	const checkMotion = createMotion();
	cleanup(() => checkMotion.stop());
	let lastChecked: boolean | null = null;

	effect(() => {
		if (!props.checkable) return;
		const active = selected();
		if (lastChecked === null) {
			lastChecked = active;
			return;
		}
		if (lastChecked === active) return;
		lastChecked = active;
		if (!active || reduceMotion()) return;
		void checkMotion.play({
			spring: MOTION_SPRING.pop,
			keyframes: {
				scale: [0.55, 1],
				opacity: [0.3, 1],
			},
		});
	});

	return (
		<BaseButton
			selected={selected()}
			disabled={props.disabled}
			accessibilityLabel={props.accessibilityLabel ?? props.title}
			testID={props.testID}
			onPress={props.onPress}
			class={cx(
				"flex-row items-center gap-2.5 rounded-(--radius) px-2.5 py-2",
				"hover:bg-muted active:bg-secondary selected:bg-accent disabled:opacity-45",
				MOTION_CLASS.row,
				FOCUS_RING,
				props.class,
			)}
		>
			<If when={props.checkable}>
				<View
					class={cx(
						"size-4 shrink-0 items-center justify-center rounded-(--radius-inset) border",
						selected()
							? "border-primary bg-primary"
							: "border-input bg-background/60",
						MOTION_CLASS.hover,
					)}
				>
					<If when={selected()}>
						<View style={checkMotion.style} class="items-center justify-center">
							<Icon name="check" size={11} color="primary-foreground" />
						</View>
					</If>
				</View>
			</If>
			<If when={props.icon}>
				{(icon) => (
					<View class="size-5 shrink-0 items-center justify-center">
						<Icon
							name={icon()}
							size={15}
							color={selected() ? "accent-foreground" : "muted-foreground"}
						/>
					</View>
				)}
			</If>
			<View class="min-w-0 flex-1 gap-0.5">
				<Text
					class={cx(
						"truncate text-sm",
						selected()
							? "font-medium text-accent-foreground"
							: "text-foreground",
					)}
				>
					{props.title}
				</Text>
				<If when={props.subtitle}>
					{(subtitle) => (
						<Text class="truncate text-xs tabular-nums text-muted-foreground">
							{subtitle()}
						</Text>
					)}
				</If>
			</View>
			<If when={props.trailing}>
				{(trailing) => (
					<View class="shrink-0 flex-row items-center gap-1.5">
						{trailing()}
					</View>
				)}
			</If>
		</BaseButton>
	);
}
