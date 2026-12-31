import { Easing, LayoutAnimation, reduceMotion } from "nsh";

/** Normative motion durations in milliseconds (tuned for crisp desktop responsiveness). */
export const MOTION_DURATION = {
	instant: 100,
	fast: 150,
	base: 180,
	slow: 240,
	slower: 320,
} as const;

/** Motion distances in points. */
export const MOTION_DISTANCE = {
	nudge: 4,
	popup: 6,
	wave: 8,
} as const;

/** Motion scales. */
export const MOTION_SCALE = {
	press: 0.97,
	iconPress: 0.95,
	enter: 0.96,
} as const;

/** Custom easing curves for snappy, zero-drag desktop motion. */
export const MOTION_EASING = {
	settle: Easing.bezier(0.22, 1, 0.36, 1),
	swift: Easing.bezier(0.2, 0, 0, 1),
} as const;

/** Spring presets for tactile physical settles and switches. */
export const MOTION_SPRING = {
	snappy: { stiffness: 520, damping: 36, mass: 1 },
	gentle: { stiffness: 360, damping: 30, mass: 1 },
	pop: { stiffness: 480, damping: 24, mass: 1 },
} as const;

/** Standard stagger step (ms) and cap for wave entrances. */
export const MOTION_STAGGER = {
	step: 35,
	rowStep: 25,
	maxRows: 10,
} as const;

/** Tailwind transition utility presets with automatic reduced-motion fallback. */
export const MOTION_CLASS = {
	hover:
		"transition-colors duration-100 ease-out motion-reduce:transition-none",
	button:
		"transition duration-100 ease-out active:scale-[0.97] motion-reduce:transition-none motion-reduce:active:scale-100",
	iconButton:
		"transition duration-100 ease-out active:scale-[0.95] motion-reduce:transition-none motion-reduce:active:scale-100",
	row: "transition-colors duration-100 ease-out motion-reduce:transition-none",
	thumb:
		"transition-transform duration-150 ease-out motion-reduce:transition-none",
	transform:
		"transition-transform duration-150 ease-out motion-reduce:transition-none",
	dropzone:
		"transition-all duration-150 ease-out motion-reduce:transition-none",
	theme:
		"transition-colors duration-150 ease-out motion-reduce:transition-none",
} as const;

/**
 * Schedules a native layout glide for a user-initiated structural mutation
 * (sidebar collapse, manual segment insert/remove). No-op when reduced motion is active.
 */
export function animateLayoutChange(speed: "fast" | "base" = "base"): void {
	if (reduceMotion()) return;
	LayoutAnimation.configureNext({
		duration: MOTION_DURATION[speed],
		update: { type: "easeInEaseOut" },
		create: { type: "easeOut", property: "opacity" },
		delete: { type: "easeIn", property: "opacity" },
	});
}
