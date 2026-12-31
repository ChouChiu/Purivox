import { Canvas, reduceMotion, token, View } from "nsh";
import { cx } from "./tokens";

export interface LevelMeterProps {
	/** Left channel peak amplitude in `[0, 1]`. */
	left: number;
	/** Right channel peak amplitude in `[0, 1]`. */
	right: number;
	/** Whether playback is active (draws calm resting level when false). */
	playing: boolean;
	accessibilityLabel?: string;
	testID?: string;
	class?: string;
}

const SEGMENTS = 14;
const DB_FLOOR = -48;

function amplitudeToNormalized(amp: number): number {
	if (!Number.isFinite(amp) || amp <= 1e-4) return 0;
	const db = 20 * Math.log10(Math.min(1, amp));
	return Math.max(0, Math.min(1, (db - DB_FLOOR) / -DB_FLOOR));
}

function segmentColor(index: number): string {
	// Top ~2 segments (> -3 dBFS) clip zone, next ~3 (-12..-3 dBFS) warn zone, rest ok.
	if (index >= SEGMENTS - 2) return token("meter-clip");
	if (index >= SEGMENTS - 5) return token("meter-warn");
	return token("meter-ok");
}

/**
 * Compact dual-channel (L/R) segmented LED stereo level meter drawn on `<Canvas>`.
 * Uses semantic theme tokens (`meter-ok`, `meter-warn`, `meter-clip`) and rests cleanly when paused.
 */
export function LevelMeter(props: LevelMeterProps) {
	return (
		<View
			testID={props.testID}
			accessibilityLabel={props.accessibilityLabel}
			accessibilityElementsHidden={!props.accessibilityLabel}
			class={cx("shrink-0 items-center justify-center", props.class)}
		>
			<Canvas
				class="h-3.5 w-20"
				draw={(ctx, size) => {
					const w = size.width;
					const h = size.height;
					if (w <= 0 || h <= 0) return;

					const gapX = 1.5;
					const gapY = 2;
					const barH = Math.max(2, (h - gapY) / 2);
					const segW = Math.max(1, (w - gapX * (SEGMENTS - 1)) / SEGMENTS);
					const radius = Math.min(1.5, barH / 2);

					const levels = props.playing
						? [
								amplitudeToNormalized(props.left),
								amplitudeToNormalized(props.right),
							]
						: [0, 0];

					const mutedColor = token("muted");
					const reduced = reduceMotion();

					for (let ch = 0; ch < 2; ch++) {
						const y = ch * (barH + gapY);
						const activeCount = Math.round(levels[ch] * SEGMENTS);
						for (let s = 0; s < SEGMENTS; s++) {
							const x = s * (segW + gapX);
							const lit = s < activeCount;
							ctx.fillStyle = lit ? segmentColor(s) : mutedColor;
							ctx.globalAlpha = lit ? (reduced ? 0.9 : 1) : 0.65;
							ctx.beginPath();
							ctx.roundRect(x, y, segW, barH, radius);
							ctx.fill();
						}
					}
					ctx.globalAlpha = 1;
				}}
			/>
		</View>
	);
}
