import { Overlay, signal, Text, View } from "nsh";
import { Toast as BaseToast, ToastStack } from "nsh/base";
import { IconButton } from "./Button";
import type { IconName } from "./Icon";
import { Icon } from "./Icon";
import type { ColorToken } from "./tokens";
import { cx, POPUP_SURFACE } from "./tokens";

export type ToastTone = "info" | "success" | "warning" | "error";

export interface ToastEntry {
	id: number;
	tone: ToastTone;
	title: string;
	description?: string;
	status: "starting" | "present" | "ending";
}

const TONE_META: Record<ToastTone, { icon: IconName; color: ColorToken }> = {
	info: { icon: "info", color: "info" },
	success: { icon: "check-circle", color: "success" },
	warning: { icon: "alert-triangle", color: "warning" },
	error: { icon: "alert-circle", color: "destructive" },
};

const items = signal<ToastEntry[]>([]);
let nextId = 1;
const timers = new Map<number, ReturnType<typeof setTimeout>>();
const enterTimers = new Map<number, ReturnType<typeof setTimeout>>();
const exitTimers = new Map<number, ReturnType<typeof setTimeout>>();

function clearTimer(
	map: Map<number, ReturnType<typeof setTimeout>>,
	id: number,
): void {
	const existing = map.get(id);
	if (existing !== undefined) {
		clearTimeout(existing);
		map.delete(id);
	}
}

function dismiss(id: number): void {
	clearTimer(timers, id);
	clearTimer(enterTimers, id);
	clearTimer(exitTimers, id);
	items.update((list) =>
		list.map((entry) =>
			entry.id === id ? { ...entry, status: "ending" } : entry,
		),
	);
	exitTimers.set(
		id,
		setTimeout(() => {
			exitTimers.delete(id);
			items.update((list) => list.filter((entry) => entry.id !== id));
		}, 200),
	);
}

function push(
	tone: ToastTone,
	title: string,
	description?: string,
	durationMs = 4000,
): number {
	const id = nextId++;
	items.update((list) => [
		...list.slice(-4),
		{ id, tone, title, description, status: "starting" },
	]);
	enterTimers.set(
		id,
		setTimeout(() => {
			enterTimers.delete(id);
			items.update((list) =>
				list.map((entry) =>
					entry.id === id && entry.status === "starting"
						? { ...entry, status: "present" }
						: entry,
				),
			);
		}, 20),
	);
	if (durationMs > 0) {
		timers.set(
			id,
			setTimeout(() => dismiss(id), durationMs),
		);
	}
	return id;
}

export const toast = {
	info: (title: string, description?: string, durationMs?: number) =>
		push("info", title, description, durationMs),
	success: (title: string, description?: string, durationMs?: number) =>
		push("success", title, description, durationMs),
	warning: (title: string, description?: string, durationMs?: number) =>
		push("warning", title, description, durationMs),
	error: (title: string, description?: string, durationMs?: number) =>
		push("error", title, description, durationMs ?? 6000),
	dismiss,
	clear: () => {
		for (const timer of timers.values()) clearTimeout(timer);
		for (const timer of enterTimers.values()) clearTimeout(timer);
		for (const timer of exitTimers.values()) clearTimeout(timer);
		timers.clear();
		enterTimers.clear();
		exitTimers.clear();
		items.set([]);
	},
};

/** Window-level toast stack overlay wrapping `nsh/base` `ToastStack` and `Toast`. */
export function ToastHost() {
	return (
		<If when={items().length > 0}>
			<Overlay class="pointer-events-none items-end justify-end p-4">
				<ToastStack
					placement="bottomRight"
					onCancel={() => {
						const last = items()[items().length - 1];
						if (last) dismiss(last.id);
					}}
					class="w-80 max-w-full"
				>
					<Each of={items()} key={(entry) => entry.id}>
						{(entry) => {
							const meta = () => TONE_META[entry().tone];
							return (
								<BaseToast
									transitionStatus={entry().status}
									accessibilityLabel={
										entry().description
											? `${entry().title}. ${entry().description}`
											: entry().title
									}
									onDismissRequest={() => dismiss(entry().id)}
									class={cx(
										POPUP_SURFACE,
										"pointer-events-auto flex-row items-start gap-3 px-4 py-3 transition duration-200 ease-out motion-reduce:transition-none",
									)}
									startingClass="opacity-0 translate-y-2"
									endingClass="opacity-0 translate-x-4"
									swipingClass="transition-none"
								>
									<View class="pt-0.5">
										<Icon name={meta().icon} size={16} color={meta().color} />
									</View>
									<View class="min-w-0 flex-1 gap-0.5">
										<Text class="text-sm font-medium text-popover-foreground">
											{entry().title}
										</Text>
										<If when={entry().description}>
											{(desc) => (
												<Text class="text-xs text-muted-foreground">
													{desc()}
												</Text>
											)}
										</If>
									</View>
									<IconButton
										icon="x"
										size="xs"
										accessibilityLabel="Dismiss"
										onPress={() => dismiss(entry().id)}
									/>
								</BaseToast>
							);
						}}
					</Each>
				</ToastStack>
			</Overlay>
		</If>
	);
}
