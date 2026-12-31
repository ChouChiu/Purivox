import { batch, signal } from "nsh";
import { animateLayoutChange } from "../ui";

export type AppSection = "home" | "studio" | "settings";

const SECTION_ORDER: Record<AppSection, number> = {
	home: 0,
	studio: 1,
	settings: 2,
};

const _section = signal<AppSection>("home");
const _sectionDirection = signal<number>(1);
const _sidebarCollapsed = signal(false);

/** Active top-level workspace section (reactive). */
export const activeSection = (): AppSection => _section();

/** Spatial direction of the last section navigation (+1 down rail, -1 up rail). */
export const sectionDirection = (): number => _sectionDirection();

/** Switches to another section; `StudioPage` stays mounted when inactive. */
export function navigateTo(section: AppSection): void {
	const prev = _section();
	if (prev === section) return;
	const dir = SECTION_ORDER[section] >= SECTION_ORDER[prev] ? 1 : -1;
	batch(() => {
		_sectionDirection.set(dir);
		_section.set(section);
	});
}

/** Whether the user manually collapsed the desktop navigation rail. */
export const sidebarCollapsed = (): boolean => _sidebarCollapsed();

/** Toggles the sidebar rail with a native layout animation. */
export function toggleSidebar(): void {
	animateLayoutChange("base");
	_sidebarCollapsed.update((collapsed) => !collapsed);
}

/** Sets sidebar collapse explicitly (for tests or responsive sync). */
export function setSidebarCollapsed(collapsed: boolean): void {
	_sidebarCollapsed.set(collapsed);
}
