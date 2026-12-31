import { platform, signal, Text, View } from "nsh";
import type { SelectItem } from "nsh/base";
import { Select as BaseSelect } from "nsh/base";
import { Icon } from "./Icon";
import { MOTION_CLASS } from "./motion";
import type { UiSize } from "./tokens";
import {
	CONTROL_SIZE,
	cx,
	FOCUS_RING,
	POPUP_ENDING,
	POPUP_MOTION,
	POPUP_STARTING,
	POPUP_SURFACE,
} from "./tokens";

export type SelectOption = SelectItem;

export interface SelectProps {
	items: SelectOption[];
	value: string | null;
	placeholder?: string;
	size?: UiSize;
	disabled?: boolean;
	searchable?: boolean;
	searchPlaceholder?: string;
	accessibilityLabel: string;
	testID?: string;
	class?: string;
	onChange: (value: string | null) => void;
}

/** Styled single-choice dropdown wrapping `nsh/base` `Select`. */
export function Select(props: SelectProps) {
	const isOpen = signal(false);
	const size = () => CONTROL_SIZE[props.size ?? "md"];
	const selectedTitle = () =>
		props.items.find((item) => item.value === props.value)?.title ?? null;

	const listMinHeight = () => {
		if (props.items.length >= 2) return "min-h-18";
		if (props.items.length === 1) return "min-h-9";
		return "";
	};

	return (
		<BaseSelect
			items={props.items}
			value={props.value}
			placeholder={props.placeholder}
			disabled={props.disabled}
			searchable={props.searchable}
			searchPlaceholder={props.searchPlaceholder}
			accessibilityLabel={props.accessibilityLabel}
			testID={props.testID}
			offset={4}
			onOpenChange={({ open }) => isOpen.set(open)}
			onChange={({ value }) => props.onChange(value)}
			class={cx("min-w-0", props.class)}
			popupClass={cx(POPUP_SURFACE, POPUP_MOTION, "p-1")}
			popupStartingClass={POPUP_STARTING}
			popupEndingClass={POPUP_ENDING}
			backdropClass={platform.desktop ? "bg-transparent" : "bg-foreground/30"}
			listClass={cx("max-h-64", listMinHeight())}
			itemClass={cx(
				"group flex-row items-center justify-between gap-2 rounded-(--radius-inset) px-2.5 py-1.5",
				"focus:bg-muted selected:bg-accent disabled:opacity-45",
				MOTION_CLASS.row,
			)}
			groupClass="px-2.5 py-1 text-xs font-medium text-muted-foreground"
			searchClass="mb-1 rounded-(--radius-inset) border border-input bg-card px-2.5 py-1 text-sm text-foreground"
			trigger={
				<View
					class={cx(
						"flex-row items-center justify-between border bg-card hover:bg-muted/50 active:bg-muted disabled:opacity-45",
						isOpen() ? "border-ring bg-muted/60" : "border-input",
						size().height,
						size().paddingX,
						size().gap,
						size().radius,
						MOTION_CLASS.hover,
						FOCUS_RING,
					)}
				>
					<Text
						class={cx(
							"min-w-0 flex-1 truncate",
							size().text,
							selectedTitle() ? "text-foreground" : "text-muted-foreground",
						)}
					>
						{selectedTitle() ?? props.placeholder ?? ""}
					</Text>
					<View
						class={cx(
							MOTION_CLASS.transform,
							isOpen() ? "rotate-180" : "rotate-0",
						)}
					>
						<Icon
							name="chevron-down"
							size={size().icon}
							color="muted-foreground"
						/>
					</View>
				</View>
			}
			renderItem={(entry) => (
				<View class="flex-1 flex-row items-center justify-between gap-2">
					<Text
						class={cx(
							"min-w-0 flex-1 truncate text-sm",
							entry.value === props.value
								? "font-medium text-accent-foreground"
								: "text-popover-foreground",
						)}
					>
						{entry.title}
					</Text>
					<If when={entry.value === props.value}>
						<Icon name="check" size={14} color="accent-foreground" />
					</If>
				</View>
			)}
		/>
	);
}
