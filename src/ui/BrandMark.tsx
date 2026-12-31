import { Image, token } from "nsh";
import { cx } from "./tokens";

export interface BrandMarkProps {
	/** Square size in points (default 28). */
	size?: number;
	class?: string;
}

function buildBrandSvg(bg: string, fg: string): string {
	const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512"><rect width="512" height="512" rx="112" fill="${bg}"/><path d="M160 392V120h116c83 0 140 43 140 116s-57 116-140 116h-56" fill="none" stroke="${fg}" stroke-linecap="round" stroke-linejoin="round" stroke-width="32"/><g fill="none" stroke="${fg}" stroke-linecap="round" stroke-width="14"><path d="M252 220v32"/><path d="M280 202v68"/><path d="M308 216v40"/></g></svg>`;
	return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}

/** Canonical Purivox brand mark rendered as a theme-reactive vector asset. */
export function BrandMark(props: BrandMarkProps) {
	const size = () => props.size ?? 28;
	return (
		<Image
			src={buildBrandSvg(token("primary"), token("primary-foreground"))}
			accessibilityLabel="Purivox"
			class={cx("shrink-0", props.class)}
			style={{ width: size(), height: size() }}
		/>
	);
}
