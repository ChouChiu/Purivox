// Enforce the Purivox NSH strict feature-driven dependency DAG & design-token invariants:
//
//   App.tsx (entry) -> src/app/ -> src/features/* -> src/shared/ -> purivox-native
//                                        |
//                                        +---> src/ui/ -> nsh/base, nsh
//
// Rules:
// 1. `src/ui/` must not import `shared`, `features/*`, `app`, `entry`, or `purivox-native`.
// 2. `src/shared/` must be UI-free: must not import `ui`, `features/*`, `app`, `entry`, or `nsh/base`.
// 3. `src/features/<name>/` must not import other `features/*`, `app`, `entry`, or `nsh/base`.
// 4. `src/app/` must not import `entry` (`App.tsx`) or `nsh/base`.
// 5. `App.tsx` (`entry`) must not import `features/*`, `nsh/base`, or `purivox-native` directly.
// 6. Cross-layer imports into `src/features/<name>` or `src/app` must target their public `index.ts` barrel.
// 7. Static design-token guard: no raw hex/rgb/hsl colors or arbitrary `[...px/pt/rem]` Tailwind literals
//    outside `theme.json` and SVG icon definitions (`src/ui/Icon.tsx`, `src/ui/BrandMark.tsx`).

import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(here, "..");
const srcRoot = resolve(repoRoot, "src");

const FROM_IMPORT =
	/(?:^|\n)\s*(?:import|export)[\s\S]*?from\s*["']([^"']+)["']/g;
const BARE_IMPORT = /(?:^|\n)\s*import\s*["']([^"']+)["']/g;
const DYNAMIC_IMPORT = /\bimport\s*\(\s*["']([^"']+)["']\s*\)/g;

const RAW_HEX_COLOR =
	/["'`][^"'`]*#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})\b[^"'`]*["'`]/g;
const RAW_FN_COLOR = /\b(?:rgba?|hsla?)\s*\(\s*\d/g;
const ARBITRARY_SIZE_CLASS =
	/\b(?:w|h|min-w|max-w|min-h|max-h|size|p|px|py|pt|pr|pb|pl|m|mx|my|mt|mr|mb|ml|gap|gap-x|gap-y|text|rounded|top|right|bottom|left|inset|inset-x|inset-y)-\[\d+(?:\.\d+)?(?:px|pt|rem)\]/g;
const PALETTE_COLOR_CLASS =
	/\b(?:bg|text|border|ring|outline|fill|stroke)-(?:slate|gray|zinc|neutral|stone|red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose)-\d{2,3}\b/g;
const BANNED_TYPE_ESCAPE =
	/\b(?:as\s+(?:any|never))\b|@ts-(?:ignore|expect-error)\b/g;

const DESIGN_TOKEN_EXEMPT = new Set([
	join("src", "ui", "Icon.tsx"),
	join("src", "ui", "BrandMark.tsx"),
]);

function* walk(directory) {
	if (!existsSync(directory)) return;
	for (const entry of readdirSync(directory, { withFileTypes: true })) {
		const path = join(directory, entry.name);
		if (entry.isDirectory()) yield* walk(path);
		else if (/\.tsx?$/.test(entry.name)) yield path;
	}
}

function layerOf(filePath) {
	const relToRepo = relative(repoRoot, filePath);
	if (!relToRepo.startsWith(`src${sep}`)) return "entry";
	const parts = relative(srcRoot, filePath).split(sep);
	if (parts[0] === "ui") return "ui";
	if (parts[0] === "shared") return "shared";
	if (parts[0] === "app") return "app";
	if (parts[0] === "features" && parts[1]) return `features/${parts[1]}`;
	return "entry";
}

function resolveTarget(file, specifier) {
	if (!specifier.startsWith(".")) {
		if (
			specifier === "purivox-native" ||
			specifier.startsWith("purivox-native/")
		) {
			return { layer: "native", resolved: null };
		}
		if (specifier === "nsh/base" || specifier.startsWith("nsh/base/")) {
			return { layer: "nsh/base", resolved: null };
		}
		return { layer: null, resolved: null };
	}
	const resolved = resolve(dirname(file), specifier);
	return { layer: layerOf(resolved), resolved };
}

function isPublicBarrel(resolved, targetLayer) {
	if (!resolved) return true;
	const relToSrc = relative(srcRoot, resolved).replace(/\.tsx?$/, "");
	const normalized = relToSrc.split(sep).join("/");
	if (targetLayer === "app") {
		return normalized === "app" || normalized === "app/index";
	}
	if (targetLayer.startsWith("features/")) {
		return normalized === targetLayer || normalized === `${targetLayer}/index`;
	}
	return true;
}

function stripComments(source) {
	return source
		.replace(/\/\*[\s\S]*?\*\//g, "")
		.replace(/(^|[^:\\])\/\/.*$/gm, "$1");
}

const files = [
	...[join(repoRoot, "App.tsx")].filter((p) => existsSync(p)),
	...walk(srcRoot),
];

const violations = [];
for (const file of files) {
	const relFile = relative(repoRoot, file);
	const from = layerOf(file);
	const source = readFileSync(file, "utf8");
	const specifiers = [
		...[...source.matchAll(FROM_IMPORT)].map((match) => match[1]),
		...[...source.matchAll(BARE_IMPORT)].map((match) => match[1]),
		...[...source.matchAll(DYNAMIC_IMPORT)].map((match) => match[1]),
	];

	for (const specifier of specifiers) {
		const where = `${relFile} -> ${specifier}`;
		const { layer: to, resolved } = resolveTarget(file, specifier);

		if (to === "nsh/base") {
			if (from !== "ui") {
				violations.push(
					`${where} (${from} must use src/ui/ wrappers instead of importing nsh/base directly)`,
				);
			}
			continue;
		}

		if (to === "native") {
			if (from === "ui" || from === "entry") {
				violations.push(
					`${where} (${from} must not import purivox-native directly)`,
				);
			}
			continue;
		}

		if (to === null || to === from) continue;

		if (from === "ui") {
			violations.push(`${where} (ui must not import ${to})`);
			continue;
		}
		if (from === "shared") {
			violations.push(
				`${where} (shared must be UI-free and must not import ${to})`,
			);
			continue;
		}
		if (from.startsWith("features/")) {
			if (to === "app" || to === "entry" || to.startsWith("features/")) {
				violations.push(`${where} (a feature must not import ${to})`);
				continue;
			}
		} else if (from === "app") {
			if (to === "entry") {
				violations.push(`${where} (app must not import entry)`);
				continue;
			}
		} else if (from === "entry") {
			if (to.startsWith("features/")) {
				violations.push(
					`${where} (entry must import features via src/app/ instead of ${to})`,
				);
				continue;
			}
		}

		// Public barrel enforcement for cross-layer imports into `features/*` or `app/`.
		if (
			(to.startsWith("features/") || to === "app") &&
			!isPublicBarrel(resolved, to)
		) {
			violations.push(
				`${where} (cross-layer imports into ${to} must use its public index.ts barrel)`,
			);
		}
	}

	// Static design-token guard (skip SVG icon definitions & test files).
	if (!DESIGN_TOKEN_EXEMPT.has(relFile) && !/\.test\.tsx?$/.test(relFile)) {
		const code = stripComments(source);
		for (const match of code.matchAll(RAW_HEX_COLOR)) {
			// Ignore URL fragments like "https://...#anchor"
			if (match[0].includes("://")) continue;
			violations.push(
				`${relFile}: raw hex color literal ${match[0]} (use semantic theme.json tokens)`,
			);
		}
		for (const match of code.matchAll(RAW_FN_COLOR)) {
			violations.push(
				`${relFile}: raw color function ${match[0]}...) (use semantic theme.json tokens)`,
			);
		}
		for (const match of code.matchAll(ARBITRARY_SIZE_CLASS)) {
			violations.push(
				`${relFile}: arbitrary size class "${match[0]}" (use Tailwind 4pt scale tokens)`,
			);
		}
		for (const match of code.matchAll(PALETTE_COLOR_CLASS)) {
			violations.push(
				`${relFile}: raw Tailwind palette color "${match[0]}" (use semantic theme.json tokens)`,
			);
		}
		for (const match of code.matchAll(BANNED_TYPE_ESCAPE)) {
			violations.push(
				`${relFile}: banned type escape "${match[0]}" (use proper types instead)`,
			);
		}
	}
}

if (violations.length > 0) {
	console.error("Invalid architecture dependencies or design-token usage:");
	for (const violation of violations) console.error(`  ${violation}`);
	process.exit(1);
}

console.log(
	`Architecture layering & design tokens intact (${files.length} files checked)`,
);
