import {
	createAnimatedValue,
	effect,
	platform,
	reduceMotion,
	Text,
	View,
} from "nsh";
import { studioState } from "../../features/reference-removal";
import { COMMANDS, formatShortcut } from "../../shared/commands";
import { SUPPORTED_LOCALES, t } from "../../shared/i18n";
import {
	language,
	setLanguage,
	setThemeMode,
	type ThemeMode,
	themeMode,
} from "../../shared/store";
import {
	Badge,
	BrandMark,
	Button,
	cx,
	GlyphSwap,
	IconButton,
	type IconName,
	Menu,
	MenuItem,
	MenuSeparator,
	MOTION_CLASS,
	MOTION_DURATION,
	MOTION_SPRING,
	SegmentedControl,
	Separator,
	Submenu,
	Tooltip,
} from "../../ui";
import {
	type AppSection,
	activeSection,
	navigateTo,
	toggleSidebar,
} from "../navigation";

const THEME_CYCLE: readonly ThemeMode[] = ["system", "light", "dark"];

const THEME_ICONS: Record<ThemeMode, IconName> = {
	system: "monitor",
	light: "sun",
	dark: "moon",
};

const THEME_LABEL_KEYS: Record<
	ThemeMode,
	"theme_auto" | "theme_light" | "theme_dark"
> = {
	system: "theme_auto",
	light: "theme_light",
	dark: "theme_dark",
};

interface NavItemConfig {
	section: AppSection;
	icon: IconName;
	labelKey: "nav_home" | "nav_mr" | "nav_settings";
	shortcut: string | null;
	testID: string;
}

const PRIMARY_NAV_ITEMS: readonly NavItemConfig[] = [
	{
		section: "home",
		icon: "home",
		labelKey: "nav_home",
		shortcut: COMMANDS.goHome.shortcut,
		testID: "nav-home",
	},
	{
		section: "studio",
		icon: "audio-waveform",
		labelKey: "nav_mr",
		shortcut: COMMANDS.goStudio.shortcut,
		testID: "nav-studio",
	},
];

const SETTINGS_NAV_ITEM: NavItemConfig = {
	section: "settings",
	icon: "settings",
	labelKey: "nav_settings",
	shortcut: COMMANDS.goSettings.shortcut,
	testID: "nav-settings",
};

/** Distance between primary nav item origins (32pt item + 4pt gap). */
const PRIMARY_NAV_STEP = 36;

function NavRailButton(props: {
	item: NavItemConfig;
	collapsed: boolean;
	pillHandled?: boolean;
}) {
	const isActive = () => activeSection() === props.item.section;
	const label = () => t(props.item.labelKey);
	const shortcut = () => formatShortcut(props.item.shortcut);
	const showRunningBadge = () =>
		props.item.section === "studio" &&
		studioState.busy() &&
		activeSection() !== "studio";

	return (
		<If
			when={props.collapsed}
			else={
				<Button
					variant="nav"
					size="md"
					icon={props.item.icon}
					selected={isActive()}
					accessibilityLabel={label()}
					testID={props.item.testID}
					class={cx(
						"w-full justify-start px-2.5",
						props.pillHandled ? "selected:bg-transparent" : "",
					)}
					onPress={() => navigateTo(props.item.section)}
				>
					<Text
						class={cx(
							"min-w-0 flex-1 truncate text-sm font-medium",
							MOTION_CLASS.hover,
							isActive() ? "text-accent-foreground" : "text-sidebar-foreground",
						)}
					>
						{label()}
					</Text>
					<If when={showRunningBadge()}>
						<Badge
							label={`${Math.round(studioState.progress())}%`}
							variant="primary"
							mono
						/>
					</If>
				</Button>
			}
		>
			<IconButton
				icon={props.item.icon}
				variant="nav"
				size="md"
				selected={isActive()}
				accessibilityLabel={label()}
				testID={props.item.testID}
				tooltip={
					<Tooltip
						label={label()}
						shortcut={shortcut() || undefined}
						placement="right"
					/>
				}
				class={cx("w-full", props.pillHandled ? "selected:bg-transparent" : "")}
				onPress={() => navigateTo(props.item.section)}
			/>
		</If>
	);
}

export interface SidebarProps {
	collapsed: boolean;
	titleBarInsetTop: number;
	appVersion: string;
	onOpenCommandPalette?: () => void;
}

/**
 * Collapsible desktop navigation rail (`216pt` -> `56pt` icon rail) with
 * sliding active pill and footer Appearance & Language cascading submenus.
 */
export function Sidebar(props: SidebarProps) {
	const pillOffsetY = createAnimatedValue(0);
	const pillOpacity = createAnimatedValue(1);

	effect(() => {
		const idx = PRIMARY_NAV_ITEMS.findIndex(
			(item) => item.section === activeSection(),
		);
		const isPrimary = idx >= 0;
		const targetY = isPrimary ? idx * PRIMARY_NAV_STEP : 0;
		const targetOpacity = isPrimary ? 1 : 0;

		if (reduceMotion()) {
			pillOffsetY.set(targetY);
			pillOpacity.set(targetOpacity);
			return;
		}
		void pillOpacity.timing(targetOpacity, {
			duration: MOTION_DURATION.fast,
			easing: "easeOut",
		});
		if (isPrimary) {
			void pillOffsetY.spring(targetY, MOTION_SPRING.snappy);
		}
	});

	const currentLocaleMeta = () => {
		const code = language();
		return (
			SUPPORTED_LOCALES.find((entry) => entry.code === code) ??
			SUPPORTED_LOCALES[0]
		);
	};

	const cycleThemeMode = () => {
		const idx = THEME_CYCLE.indexOf(themeMode());
		const next = THEME_CYCLE[(idx + 1) % THEME_CYCLE.length];
		setThemeMode(next);
	};

	return (
		<View
			testID="app-sidebar"
			class={cx(
				"shrink-0 border-r border-border bg-sidebar",
				MOTION_CLASS.theme,
				props.collapsed ? "w-14" : "w-54",
			)}
		>
			{/* Custom title bar top spacer for macOS left-side traffic lights only */}
			<If when={platform.os === "macos" && props.titleBarInsetTop > 0}>
				<View
					desktop={{ windowDrag: true }}
					style={{ height: props.titleBarInsetTop }}
				/>
			</If>

			{/* Brand header & collapse toggle */}
			<View
				desktop={{ windowDrag: true }}
				class={cx(
					"flex-row items-center gap-2 px-3 py-3",
					props.collapsed ? "justify-center px-2" : "justify-between",
				)}
			>
				<If
					when={props.collapsed}
					else={
						<View class="min-w-0 flex-1 flex-row items-center gap-2.5">
							<BrandMark size={24} />
							<View class="min-w-0 flex-1">
								<Text class="truncate text-sm font-semibold text-sidebar-foreground">
									Purivox
								</Text>
								<Text class="truncate text-xs tabular-nums text-muted-foreground">
									{`v${props.appVersion}`}
								</Text>
							</View>
						</View>
					}
				>
					<BrandMark size={24} />
				</If>
				<If when={!props.collapsed}>
					<IconButton
						icon="panel-left"
						variant="ghost"
						size="sm"
						accessibilityLabel={t("nav_toggle_sidebar")}
						testID="sidebar-collapse-btn"
						tooltip={
							<Tooltip
								label={t("nav_toggle_sidebar")}
								shortcut={formatShortcut(COMMANDS.toggleSidebar.shortcut)}
								placement="right"
							/>
						}
						onPress={toggleSidebar}
					/>
				</If>
			</View>

			<If when={props.collapsed}>
				<View class="items-center gap-1 px-2 pb-1">
					<IconButton
						icon="panel-left"
						variant="ghost"
						size="sm"
						accessibilityLabel={t("nav_toggle_sidebar")}
						testID="sidebar-collapse-btn"
						tooltip={
							<Tooltip
								label={t("nav_toggle_sidebar")}
								shortcut={formatShortcut(COMMANDS.toggleSidebar.shortcut)}
								placement="right"
							/>
						}
						onPress={toggleSidebar}
					/>
					<IconButton
						icon="search"
						variant="subtle"
						size="sm"
						accessibilityLabel={t("cmd_palette_open")}
						testID="sidebar-command-palette-btn"
						tooltip={
							<Tooltip
								label={t("cmd_palette_open")}
								shortcut={formatShortcut(COMMANDS.openCommandPalette.shortcut)}
								placement="right"
							/>
						}
						onPress={props.onOpenCommandPalette}
					/>
				</View>
			</If>

			<If when={!props.collapsed}>
				<View class="px-2 pb-2">
					<Button
						variant="subtle"
						size="sm"
						icon="search"
						accessibilityLabel={t("cmd_palette_open")}
						testID="sidebar-command-palette-btn"
						class="h-8 w-full justify-between px-2.5"
						onPress={props.onOpenCommandPalette}
					>
						<Text class="min-w-0 flex-1 truncate text-xs text-muted-foreground">
							{t("cmd_palette_open")}
						</Text>
						<Text class="shrink-0 text-xs tabular-nums text-muted-foreground">
							{formatShortcut(COMMANDS.openCommandPalette.shortcut)}
						</Text>
					</Button>
				</View>
			</If>

			{/* Primary navigation items with single sliding active pill */}
			<View class="relative flex-1 gap-1 px-2 py-1">
				<View
					accessibilityElementsHidden
					style={{
						opacity: pillOpacity,
						transform: [{ translateY: pillOffsetY }],
					}}
					class="absolute inset-x-2 top-1 h-8 rounded-(--radius) bg-accent"
				/>
				<Each of={PRIMARY_NAV_ITEMS} key={(item) => item.section}>
					{(item) => (
						<NavRailButton
							item={item()}
							collapsed={props.collapsed}
							pillHandled
						/>
					)}
				</Each>
			</View>

			{/* Footer: Settings + clean 2-control row (Theme toggle + Language/Appearance menu) */}
			<View class="gap-1.5 px-2 py-2.5">
				<Separator />
				<NavRailButton item={SETTINGS_NAV_ITEM} collapsed={props.collapsed} />
				<View
					class={cx(
						"flex-row items-center gap-1.5 pt-0.5",
						props.collapsed ? "flex-col" : "justify-between px-0.5",
					)}
				>
					<If
						when={props.collapsed}
						else={
							<SegmentedControl<ThemeMode>
								size="sm"
								bordered
								value={themeMode()}
								accessibilityLabel={t("theme_label")}
								testID="sidebar-theme-toggle"
								class="h-8"
								onChange={setThemeMode}
								items={THEME_CYCLE.map((mode) => ({
									value: mode,
									label: t(THEME_LABEL_KEYS[mode]),
									icon: THEME_ICONS[mode],
									iconOnly: true,
								}))}
							/>
						}
					>
						<Button
							variant="ghost"
							size="sm"
							accessibilityLabel={`${t("theme_label")}: ${t(THEME_LABEL_KEYS[themeMode()])}`}
							testID="sidebar-theme-toggle"
							tooltip={
								<Tooltip
									label={`${t("theme_label")}: ${t(THEME_LABEL_KEYS[themeMode()])}`}
									placement="right"
								/>
							}
							class="size-6 shrink-0 px-0"
							onPress={cycleThemeMode}
						>
							<GlyphSwap
								name={THEME_ICONS[themeMode()]}
								size={14}
								color="foreground"
							/>
						</Button>
					</If>
					<Menu
						placement="top"
						align="end"
						trigger={
							<If
								when={props.collapsed}
								else={
									<Button
										variant="subtle"
										size="sm"
										icon="globe"
										label={currentLocaleMeta().label}
										accessibilityLabel={t("lang_label")}
										testID="sidebar-language-btn"
										class="h-8 px-2.5"
									/>
								}
							>
								<IconButton
									icon="globe"
									variant="ghost"
									size="sm"
									accessibilityLabel={t("lang_label")}
									testID="sidebar-language-btn"
									tooltip={
										<Tooltip
											label={`${t("lang_label")}: ${currentLocaleMeta().label}`}
											placement="right"
										/>
									}
								/>
							</If>
						}
					>
						<Each of={SUPPORTED_LOCALES} key={(entry) => entry.code}>
							{(entry) => (
								<MenuItem
									label={entry().label}
									checked={language() === entry().code}
									onSelect={() => setLanguage(entry().code)}
								/>
							)}
						</Each>
						<MenuSeparator />
						<Submenu
							label={t("menu_appearance")}
							icon={THEME_ICONS[themeMode()]}
						>
							<Each of={THEME_CYCLE} key={(mode) => mode}>
								{(mode) => (
									<MenuItem
										label={t(THEME_LABEL_KEYS[mode()])}
										icon={THEME_ICONS[mode()]}
										checked={themeMode() === mode()}
										onSelect={() => setThemeMode(mode())}
									/>
								)}
							</Each>
						</Submenu>
					</Menu>
				</View>
			</View>
		</View>
	);
}
