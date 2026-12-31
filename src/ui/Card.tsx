import type { JSX } from "nsh";
import { Text, View } from "nsh";
import { MOTION_CLASS } from "./motion";
import { cx } from "./tokens";

export interface CardProps {
	children?: JSX.Element;
	class?: string;
	testID?: string;
}

/** Flat bordered surface container (`bg-card` + hairline `border-border`, no shadow). */
export function Card(props: CardProps) {
	return (
		<View
			testID={props.testID}
			class={cx(
				"rounded-(--radius-lg) border border-border bg-card text-card-foreground",
				MOTION_CLASS.theme,
				props.class,
			)}
		>
			{props.children}
		</View>
	);
}

export interface CardHeaderProps {
	title: string;
	description?: string;
	trailing?: JSX.Element;
	class?: string;
}

/** Standardized card header with section-role heading and optional trailing controls. */
export function CardHeader(props: CardHeaderProps) {
	return (
		<View
			class={cx(
				"flex-row items-start justify-between gap-3 px-4 pt-4 pb-2",
				props.class,
			)}
		>
			<View class="min-w-0 flex-1 gap-0.5">
				{/* biome-ignore lint/a11y/useValidAriaRole: NSH uses AccessibilityRole "header" for section headings */}
				<Text role="header" class="text-sm font-semibold text-card-foreground">
					{props.title}
				</Text>
				<If when={props.description}>
					{(desc) => (
						<Text class="text-xs text-muted-foreground">{desc()}</Text>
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
		</View>
	);
}

export interface CardContentProps {
	children?: JSX.Element;
	class?: string;
}

export function CardContent(props: CardContentProps) {
	return (
		<View class={cx("gap-3 px-4 pb-4", props.class)}>{props.children}</View>
	);
}

export interface CardFooterProps {
	children?: JSX.Element;
	class?: string;
}

export function CardFooter(props: CardFooterProps) {
	return (
		<View
			class={cx(
				"flex-row items-center justify-end gap-2 border-t border-border px-4 py-3",
				props.class,
			)}
		>
			{props.children}
		</View>
	);
}
