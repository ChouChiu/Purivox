import type { InputRef, ViewRef } from "nsh";
import { signal, Text, View } from "nsh";
import { Input as BaseInput } from "nsh/base";
import { Icon } from "./Icon";
import { MOTION_CLASS } from "./motion";
import type { UiSize } from "./tokens";
import { CONTROL_SIZE, cx, FOCUS_RING } from "./tokens";

export interface InputProps {
	value?: string;
	defaultValue?: string;
	placeholder?: string;
	size?: UiSize;
	disabled?: boolean;
	readonly?: boolean;
	invalid?: boolean;
	multiline?: boolean;
	masked?: boolean;
	mono?: boolean;
	keyboardType?: "default" | "decimal-pad" | "email-address" | "url";
	returnKeyType?: "default" | "done" | "go" | "next" | "search" | "send";
	accessibilityLabel?: string;
	accessibilityDescribedBy?: ViewRef | null;
	testID?: string;
	class?: string;
	ref?: InputRef | ((input: InputRef) => void);
	onChange?: (value: string) => void;
	onSubmit?: (text: string) => void;
	onBlur?: () => void;
	onFocus?: () => void;
}

/** Styled single-line or multiline text field wrapping `nsh/base` `Input`. */
export function Input(props: InputProps) {
	const size = () => CONTROL_SIZE[props.size ?? "md"];
	return (
		<BaseInput
			ref={props.ref}
			value={props.value}
			defaultValue={props.defaultValue}
			placeholder={props.placeholder}
			readonly={Boolean(props.disabled || props.readonly)}
			multiline={props.multiline}
			masked={props.masked}
			keyboardType={props.keyboardType}
			returnKeyType={props.returnKeyType}
			accessibilityLabel={props.accessibilityLabel}
			accessibilityState={{
				invalid: Boolean(props.invalid),
				disabled: Boolean(props.disabled),
			}}
			accessibilityDescribedBy={props.accessibilityDescribedBy}
			testID={props.testID}
			onChange={({ value }) => props.onChange?.(value)}
			onSubmit={({ text }) => props.onSubmit?.(text)}
			onBlur={props.onBlur}
			onFocus={props.onFocus}
			class={cx(
				"border bg-card text-foreground placeholder:text-muted-foreground",
				props.multiline ? "min-h-20 py-2" : size().height,
				size().paddingX,
				size().text,
				size().radius,
				props.mono ? "tabular-nums" : "",
				props.invalid
					? "border-destructive focus:border-destructive"
					: "border-input focus:border-ring",
				props.disabled ? "opacity-50" : "",
				MOTION_CLASS.hover,
				FOCUS_RING,
				props.class,
			)}
		/>
	);
}

export interface SearchInputProps {
	value: string;
	placeholder?: string;
	size?: UiSize;
	disabled?: boolean;
	accessibilityLabel: string;
	testID?: string;
	class?: string;
	ref?: InputRef | ((input: InputRef) => void);
	onChange: (value: string) => void;
	onSubmit?: (text: string) => void;
}

/** Input with a leading Lucide search icon for filtering lists or querying remote sources. */
export function SearchInput(props: SearchInputProps) {
	const size = () => CONTROL_SIZE[props.size ?? "md"];
	return (
		<View
			class={cx(
				"flex-row items-center border border-input bg-card focus-within:border-ring focus-within:ring-2 focus-within:ring-ring focus-within:ring-offset-1 focus-within:ring-offset-background",
				size().height,
				size().paddingX,
				size().gap,
				size().radius,
				MOTION_CLASS.hover,
				props.disabled ? "opacity-50" : "",
				props.class,
			)}
		>
			<Icon name="search" size={size().icon} color="muted-foreground" />
			<BaseInput
				ref={props.ref}
				value={props.value}
				placeholder={props.placeholder}
				readonly={Boolean(props.disabled)}
				returnKeyType="search"
				accessibilityLabel={props.accessibilityLabel}
				accessibilityState={{ disabled: Boolean(props.disabled) }}
				testID={props.testID}
				onChange={({ value }) => props.onChange(value)}
				onSubmit={({ text }) => props.onSubmit?.(text)}
				class={cx(
					"min-w-0 flex-1 bg-transparent text-foreground placeholder:text-muted-foreground",
					size().text,
				)}
			/>
		</View>
	);
}

export interface FieldProps {
	label: string;
	value: string;
	onChange: (value: string) => void;
	placeholder?: string;
	help?: string;
	error?: string | null;
	size?: UiSize;
	disabled?: boolean;
	readonly?: boolean;
	multiline?: boolean;
	masked?: boolean;
	mono?: boolean;
	keyboardType?: "default" | "decimal-pad" | "email-address" | "url";
	returnKeyType?: "default" | "done" | "go" | "next" | "search" | "send";
	testID?: string;
	class?: string;
	ref?: InputRef | ((input: InputRef) => void);
	onSubmit?: (text: string) => void;
	onBlur?: () => void;
}

/** Labeled input field with accessible help/error description line. */
export function Field(props: FieldProps) {
	const messageRef = signal<ViewRef>();
	const message = () => props.error ?? props.help;
	return (
		<View class={cx("gap-1.5", props.class)}>
			<Text class="text-xs font-medium text-foreground">{props.label}</Text>
			<Input
				ref={props.ref}
				value={props.value}
				placeholder={props.placeholder}
				size={props.size}
				disabled={props.disabled}
				readonly={props.readonly}
				invalid={Boolean(props.error)}
				multiline={props.multiline}
				masked={props.masked}
				mono={props.mono}
				keyboardType={props.keyboardType}
				returnKeyType={props.returnKeyType}
				accessibilityLabel={props.label}
				accessibilityDescribedBy={message() ? (messageRef() ?? null) : null}
				testID={props.testID}
				onChange={props.onChange}
				onSubmit={props.onSubmit}
				onBlur={props.onBlur}
			/>
			<If when={message()}>
				{(text) => (
					<Text
						ref={messageRef}
						class={cx(
							"text-xs",
							props.error ? "text-destructive" : "text-muted-foreground",
						)}
					>
						{text()}
					</Text>
				)}
			</If>
		</View>
	);
}
