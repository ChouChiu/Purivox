import type { JSX } from "nsh";
import {
	cleanup,
	colorScheme,
	createAnimatedValue,
	createMotion,
	effect,
	reduceMotion,
	Shader,
	shadersAvailable,
	signal,
	Text,
	token,
	View,
} from "nsh";
import type { IconName } from "./Icon";
import { Icon } from "./Icon";
import {
	MOTION_DISTANCE,
	MOTION_DURATION,
	MOTION_EASING,
	MOTION_SPRING,
} from "./motion";
import { THEME_RING_SHADER } from "./shaders";
import type { ColorToken } from "./tokens";
import { cx } from "./tokens";

export interface RevealProps {
	/** Vertical rise distance in points (default `MOTION_DISTANCE.popup`, 8pt). */
	distance?: number;
	/** Delay before starting in ms (for staggered entrances). */
	delay?: number;
	/** Duration preset (default `"base"`). */
	speed?: "fast" | "base" | "slow";
	class?: string;
	testID?: string;
	children: JSX.Element;
}

/**
 * Smooth one-shot entrance container (fade + subtle upward rise).
 * Runs natively on the UI thread and becomes an instant no-op when `reduceMotion()` is active.
 */
export function Reveal(props: RevealProps) {
	const distance = props.distance ?? MOTION_DISTANCE.popup;
	const duration = MOTION_DURATION[props.speed ?? "fast"];
	const motion = createMotion(
		reduceMotion()
			? undefined
			: {
					initial: { opacity: 0.25, translateY: distance },
					enter: {
						duration,
						delay: props.delay ?? 0,
						easing: MOTION_EASING.settle,
						keyframes: {
							opacity: [0.25, 1],
							translateY: [distance, 0],
						},
					},
				},
	);
	cleanup(() => motion.stop());

	return (
		<View testID={props.testID} style={motion.style} class={props.class}>
			{props.children}
		</View>
	);
}

export interface GlyphSwapProps {
	name: IconName;
	size?: number;
	color?: ColorToken;
	class?: string;
}

/**
 * Icon wrapper that plays a crisp spring scale-and-fade swap whenever `name` changes
 * (Play <-> Pause, Mute <-> Unmute, Sun <-> Moon <-> Monitor).
 */
export function GlyphSwap(props: GlyphSwapProps) {
	const motion = createMotion();
	cleanup(() => motion.stop());
	let lastIcon: IconName | null = null;

	effect(() => {
		const current = props.name;
		if (lastIcon === null) {
			lastIcon = current;
			return;
		}
		if (lastIcon === current) return;
		lastIcon = current;
		if (reduceMotion()) return;
		void motion.play({
			spring: MOTION_SPRING.pop,
			keyframes: {
				opacity: [0.25, 1],
				scale: [0.65, 1],
			},
		});
	});

	return (
		<View
			style={motion.style}
			class={cx("items-center justify-center", props.class)}
		>
			<Icon name={props.name} size={props.size} color={props.color} />
		</View>
	);
}

export interface PhaseTextProps {
	text: string;
	class?: string;
	testID?: string;
}

/**
 * Status / phase label that gently rises (`4pt`) and fades in whenever `text` changes.
 */
export function PhaseText(props: PhaseTextProps) {
	const motion = createMotion();
	cleanup(() => motion.stop());
	let lastText: string | null = null;

	effect(() => {
		const current = props.text;
		if (lastText === null) {
			lastText = current;
			return;
		}
		if (lastText === current) return;
		lastText = current;
		if (reduceMotion()) return;
		void motion.play({
			duration: MOTION_DURATION.fast,
			easing: MOTION_EASING.settle,
			keyframes: {
				opacity: [0.45, 1],
				translateY: [MOTION_DISTANCE.nudge, 0],
			},
		});
	});

	return (
		<View style={motion.style} class="min-w-0">
			<Text testID={props.testID} class={props.class}>
				{props.text}
			</Text>
		</View>
	);
}

export interface PlayingBarsProps {
	/** Animates when true; rests statically when false or reduced motion. */
	playing: boolean;
	/** Theme color token for the equalizer bars (default `"primary"`). */
	color?: "primary" | "wave-backing" | "muted-foreground";
	class?: string;
}

const BAR_COLOR_CLASS: Record<
	NonNullable<PlayingBarsProps["color"]>,
	string
> = {
	primary: "bg-primary",
	"wave-backing": "bg-wave-backing",
	"muted-foreground": "bg-muted-foreground/70",
};

const BAR_SPECS = [
	{ id: 0, rest: 4, duration: 520, delay: 0 },
	{ id: 1, rest: 7, duration: 430, delay: 110 },
	{ id: 2, rest: 5, duration: 580, delay: 60 },
	{ id: 3, rest: 3, duration: 470, delay: 170 },
] as const;

/**
 * Compact 4-bar equalizer indicator rendered with native theme-colored bars.
 * Animates smoothly on the UI thread while playing and rests calmly when paused.
 */
export function PlayingBars(props: PlayingBarsProps) {
	const colorClass = () => BAR_COLOR_CLASS[props.color ?? "primary"];

	return (
		<View
			accessibilityElementsHidden
			class={cx(
				"h-3.5 w-4 shrink-0 flex-row items-center justify-between",
				props.class,
			)}
		>
			{BAR_SPECS.map((spec) => {
				const motion = createMotion();
				cleanup(() => motion.stop());
				let wasPlaying = false;

				effect(() => {
					const active = props.playing && !reduceMotion();
					motion.stop();
					if (!active) {
						if (wasPlaying) {
							wasPlaying = false;
							void motion.play({
								duration: 120,
								easing: "easeOut",
								keyframes: {
									scaleY: [1],
								},
							});
						}
						return;
					}
					wasPlaying = true;
					void motion.play({
						duration: spec.duration,
						delay: spec.delay,
						easing: "easeInOut",
						iterations: "infinite",
						direction: "alternate",
						keyframes: {
							scaleY: [0.45, 1.35],
						},
					});
				});

				return (
					<View
						style={[motion.style, { height: props.playing ? 9 : spec.rest }]}
						class={cx("w-0.5 rounded-full", colorClass())}
					/>
				);
			})}
		</View>
	);
}

/**
 * Full-window circular ring wave overlay triggered whenever `colorScheme()` flips
 * between light and dark. Unmounts immediately when settled so it uses zero GPU at rest.
 */
export function ThemeRingOverlay() {
	const active = signal(false);
	const fromBg = signal<string>(token("background"));
	const progress = createAnimatedValue(1);
	let lastScheme: "light" | "dark" | null = null;
	let lastBg: string = token("background");
	let runToken = 0;

	cleanup(() => {
		runToken += 1;
		progress.stop();
	});

	effect(() => {
		const scheme = colorScheme();
		const currentBg = token("background");
		if (lastScheme === null) {
			lastScheme = scheme;
			lastBg = currentBg;
			return;
		}
		if (lastScheme === scheme) {
			lastBg = currentBg;
			return;
		}
		const prevBg = lastBg;
		lastScheme = scheme;
		lastBg = currentBg;

		if (reduceMotion() || !shadersAvailable()) return;

		const id = ++runToken;
		fromBg.set(prevBg);
		progress.stop();
		progress.set(0);
		active.set(true);

		void progress
			.timing(1, {
				duration: 360,
				easing: MOTION_EASING.settle,
			})
			.then(() => {
				if (runToken === id) {
					active.set(false);
				}
			});
	});

	return (
		<If when={active()}>
			<Shader
				accessibilityElementsHidden
				source={THEME_RING_SHADER}
				uniforms={{
					progress,
					origin: [0.08, 0.92],
					from_bg: fromBg(),
					ring_color: token("primary"),
				}}
				class="pointer-events-none absolute inset-0"
			/>
		</If>
	);
}
