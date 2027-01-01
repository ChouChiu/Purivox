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
					const activeCounts = [
						Math.round(levels[0] * SEGMENTS),
						Math.round(levels[1] * SEGMENTS),
					];

					// Batch unlit segments into one path and lit segments by color zone (<=4 fills total).
					ctx.fillStyle = mutedColor;
					ctx.globalAlpha = 0.65;
					ctx.beginPath();
					for (let ch = 0; ch < 2; ch++) {
						const y = ch * (barH + gapY);
						for (let s = activeCounts[ch]; s < SEGMENTS; s++) {
							ctx.roundRect(s * (segW + gapX), y, segW, barH, radius);
						}
					}
					ctx.fill();

					const maxActive = Math.max(activeCounts[0], activeCounts[1]);
					if (maxActive > 0) {
						const zones: Array<[number, number, string]> = [
							[0, SEGMENTS - 5, token("meter-ok")],
							[SEGMENTS - 5, SEGMENTS - 2, token("meter-warn")],
							[SEGMENTS - 2, SEGMENTS, token("meter-clip")],
						];
						ctx.globalAlpha = reduced ? 0.9 : 1;
						for (const [zStart, zEnd, color] of zones) {
							if (maxActive <= zStart) break;
							ctx.fillStyle = color;
							ctx.beginPath();
							for (let ch = 0; ch < 2; ch++) {
								const end = Math.min(zEnd, activeCounts[ch]);
								if (end <= zStart) continue;
								const y = ch * (barH + gapY);
								for (let s = zStart; s < end; s++) {
									ctx.roundRect(s * (segW + gapX), y, segW, barH, radius);
								}
							}
							ctx.fill();
						}
					}
					ctx.globalAlpha = 1;
				}}
			/>
		</View>
	);
}
