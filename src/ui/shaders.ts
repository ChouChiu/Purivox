/**
 * WGSL GPU shaders for NSH `<Shader>`.
 * Live transitions consume theme colors via uniforms from `token(...)`.
 */

/**
 * Full-window crisp circular iris reveal (VitePress-inspired) for Light <-> Dark theme switches.
 * Driven by an animated `uniforms.progress` (0 -> 1); requires no offscreen snapshot
 * capture, so it runs smoothly at native refresh rate on GTK4 Linux, macOS, Windows, and Web.
 */
export const THEME_RING_SHADER = `
struct Uniforms {
	progress: f32,
	origin: vec2f,
	from_bg: vec4f,
	ring_color: vec4f,
}

fn shade(uv: vec2f) -> vec4f {
	let p = clamp(uniforms.progress, 0.0, 1.0);
	let aspect = max(nsh.size.x / max(nsh.size.y, 1.0), 0.1);
	let delta = (uv - uniforms.origin) * vec2f(aspect, 1.0);
	let dist = length(delta);

	// Farthest corner (top-right) in aspect-corrected space.
	let max_dist = length((vec2f(1.0, 0.0) - uniforms.origin) * vec2f(aspect, 1.0));
	let feather = 0.014 * max_dist;
	let radius = p * (max_dist + feather);

	// Crisp circular frontier peeling away the previous theme background.
	let outside = smoothstep(radius - feather, radius, dist);
	let alpha = outside * (1.0 - p * 0.15);
	return vec4f(uniforms.from_bg.rgb, clamp(alpha, 0.0, 1.0));
}
`;
