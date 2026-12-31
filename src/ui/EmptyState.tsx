import type { JSX } from "nsh";
import { Text, View } from "nsh";
import type { IconName } from "./Icon";
import { Icon } from "./Icon";
import { cx } from "./tokens";

export interface EmptyStateProps {
	icon: IconName;
	title: string;
	description?: string;
	action?: JSX.Element;
	class?: string;
}

/** Quiet, centered empty state explaining what belongs in the region and what to do next. */
export function EmptyState(props: EmptyStateProps) {
	return (
		<View
			class={cx("items-center justify-center gap-2.5 px-6 py-8", props.class)}
		>
			<View class="size-10 items-center justify-center rounded-(--radius-lg) border border-border bg-muted/60">
				<Icon name={props.icon} size={20} color="muted-foreground" />
			</View>
			<View class="items-center gap-1">
				<Text class="text-sm font-medium text-foreground">{props.title}</Text>
				<If when={props.description}>
					{(desc) => (
						<Text class="max-w-sm text-center text-xs text-muted-foreground">
							{desc()}
						</Text>
					)}
				</If>
			</View>
			<If when={props.action}>
				{(action) => <View class="pt-1">{action()}</View>}
			</If>
		</View>
	);
}
