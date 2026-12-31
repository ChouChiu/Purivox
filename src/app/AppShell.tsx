import {
	cleanup,
	createMotion,
	effect,
	platform,
	reduceMotion,
	signal,
	View,
	windowSize,
} from "nsh";
import { titleBar } from "nsh/desktop";
import {
	DownloadDialog,
	type DownloadTarget,
	openDownloadDialog,
} from "../features/fetch-audio";
import {
	HomePage,
	type RecentSession,
	recordRecentSession,
} from "../features/home";
import {
	addSourceFiles,
	handleFileDropUris,
	handleSmartFileDrop,
	loadSession,
	pickSourceFiles,
	pickSourceFolder,
	pickStageFile,
	registerStudioCommands,
	StudioPage,
	setStageFile,
} from "../features/reference-removal";
import {
	checkForUpdates,
	SettingsPage,
	UpdateDialog,
} from "../features/settings";
import { purivoxNative } from "../shared/audio/nativeClient";
import { registerCommand } from "../shared/commands";
import { updateInfo } from "../shared/store";
import {
	cx,
	MOTION_CLASS,
	MOTION_DISTANCE,
	MOTION_DURATION,
	MOTION_EASING,
} from "../ui";
import { syncApplicationMenu } from "./AppMenu";
import { CommandPaletteModal } from "./components/CommandPaletteModal";
import { ShortcutsDialog } from "./components/ShortcutsDialog";
import { Sidebar } from "./components/Sidebar";
import {
	activeSection,
	navigateTo,
	sectionDirection,
	sidebarCollapsed,
	toggleSidebar,
} from "./navigation";
import { bindWindowShortcuts } from "./shortcuts";

const SIDEBAR_AUTO_COLLAPSE_WIDTH = 860;

/**
 * Top-level Purivox application shell:
 * - Responsive collapsible navigation rail (`216pt` -> `56pt` below `860pt`)
 * - Window-level smart file drop fallback routing dropped audio into Studio
 * - Persistent mounted `StudioPage` (hidden while viewing Home or Settings)
 * - Fetch Audio modal, native `AppMenu`, Shortcuts dialog, and window-level shortcuts
 */
export function AppShell() {
	const menuUpdateDialogOpen = signal(false);
	const shortcutsDialogOpen = signal(false);
	const commandPaletteOpen = signal(false);
	const windowDragActive = signal(false);

	const sectionMotion = createMotion();
	cleanup(() => sectionMotion.stop());
	let lastSection: ReturnType<typeof activeSection> | null = null;

	effect(() => {
		const next = activeSection();
		if (lastSection === null) {
			lastSection = next;
			return;
		}
		if (lastSection === next) return;
		lastSection = next;
		if (reduceMotion()) return;
		const dir = sectionDirection();
		void sectionMotion.play({
			duration: MOTION_DURATION.fast,
			easing: MOTION_EASING.settle,
			keyframes: {
				opacity: [0.45, 1],
				translateY: [dir * MOTION_DISTANCE.wave, 0],
			},
		});
	});

	const isCollapsed = () =>
		sidebarCollapsed() || windowSize().width < SIDEBAR_AUTO_COLLAPSE_WIDTH;

	const titleBarInsetTop = () => {
		if (!platform.desktop) return 0;
		const bar = titleBar();
		return Math.max(bar.height, 0);
	};

	const handleSelectDownloadedTracks = (
		paths: string[],
		target: DownloadTarget,
	) => {
		if (paths.length === 0) return;
		if (target === "stage") {
			void setStageFile(paths[0]);
		} else {
			void addSourceFiles(paths);
		}
		navigateTo("studio");
	};

	const handleDropUris = (uris: string[]) => {
		windowDragActive.set(false);
		if (uris.length === 0) return;
		void handleSmartFileDrop(uris);
		navigateTo("studio");
	};

	const handleOpenRecentSession = (session: RecentSession) => {
		void loadSession(session.stagePath, session.sourcePaths);
		navigateTo("studio");
	};

	// Register studio and global shell commands once for this window.
	const disposeStudioCommands = registerStudioCommands((target) => {
		openDownloadDialog(target ?? "source", "results");
	});
	const disposeShellCommands = [
		registerCommand("openCommandPalette", () => {
			commandPaletteOpen.set(!commandPaletteOpen());
		}),
		registerCommand("toggleSidebar", toggleSidebar),
		registerCommand("goHome", () => navigateTo("home")),
		registerCommand("goStudio", () => navigateTo("studio")),
		registerCommand("goSettings", () => navigateTo("settings")),
		registerCommand("openSettings", () => navigateTo("settings")),
	];
	cleanup(() => {
		disposeStudioCommands();
		for (const dispose of disposeShellCommands) dispose();
	});

	bindWindowShortcuts();

	syncApplicationMenu({
		onCheckUpdates: () => {
			void checkForUpdates(false).then((hasUpdate) => {
				if (hasUpdate) menuUpdateDialogOpen.set(true);
			});
		},
		onShowShortcuts: () => {
			shortcutsDialogOpen.set(true);
		},
	});

	const appVersion = purivoxNative.version();

	return (
		<View
			testID="app-shell"
			onFileDragEnter={() => windowDragActive.set(true)}
			onFileDragLeave={() => windowDragActive.set(false)}
			onFileDrop={({ uris }) => handleDropUris(uris)}
			class={cx(
				"min-h-0 flex-1 flex-row bg-background",
				MOTION_CLASS.theme,
				windowDragActive() ? "ring-2 ring-inset ring-primary/50" : "",
			)}
		>
			<Sidebar
				collapsed={isCollapsed()}
				titleBarInsetTop={titleBarInsetTop()}
				appVersion={appVersion}
				onOpenCommandPalette={() => commandPaletteOpen.set(true)}
			/>

			{/* Main content area with native directional fade + glide page transition */}
			<View
				class={cx("min-h-0 min-w-0 flex-1 bg-background", MOTION_CLASS.theme)}
			>
				<If when={titleBarInsetTop() > 0}>
					<View
						desktop={{ windowDrag: true }}
						style={{ height: titleBarInsetTop() }}
						class={cx("shrink-0 bg-background", MOTION_CLASS.theme)}
					/>
				</If>

				<View style={sectionMotion.style} class="min-h-0 min-w-0 flex-1">
					{/* Persistent StudioPage: hidden when viewing Home or Settings so jobs & preview never reset */}
					<View
						testID="studio-workspace-host"
						class={cx(
							"min-h-0 flex-1",
							activeSection() === "studio" ? "flex" : "hidden",
						)}
					>
						<StudioPage
							active={activeSection() === "studio"}
							onOpenFetch={(target) => openDownloadDialog(target)}
							onRecordSession={(stagePath, sourcePaths) =>
								recordRecentSession(stagePath, sourcePaths)
							}
						/>
					</View>

					<If when={activeSection() === "home"}>
						<HomePage
							onOpenWorkspace={() => navigateTo("studio")}
							onOpenImport={() => openDownloadDialog("stage", "local")}
							onDropFiles={handleDropUris}
							onOpenSession={handleOpenRecentSession}
						/>
					</If>

					<If when={activeSection() === "settings"}>
						<SettingsPage />
					</If>
				</View>
			</View>

			{/* Unified Import Audio modal (Local files / Search results / Downloaded) */}
			<DownloadDialog
				onSelectTracks={handleSelectDownloadedTracks}
				onPickLocalFiles={async (target) => {
					if (target === "stage") {
						const picked = await pickStageFile();
						if (!picked) return false;
					} else {
						const picked = await pickSourceFiles();
						if (picked.length === 0) return false;
					}
					navigateTo("studio");
					return true;
				}}
				onPickLocalFolder={async () => {
					const picked = await pickSourceFolder();
					if (picked.length === 0) return false;
					navigateTo("studio");
					return true;
				}}
				onDropFiles={(uris, target) => {
					void handleFileDropUris(uris, target);
					navigateTo("studio");
				}}
			/>

			{/* Menu-triggered Update Dialog */}
			<UpdateDialog
				open={menuUpdateDialogOpen()}
				info={updateInfo()}
				onOpenChange={menuUpdateDialogOpen.set}
			/>

			{/* Keyboard shortcuts overview dialog */}
			<ShortcutsDialog
				open={shortcutsDialogOpen()}
				onOpenChange={shortcutsDialogOpen.set}
			/>

			{/* Global keyboard-first command palette */}
			<CommandPaletteModal
				open={commandPaletteOpen()}
				onOpenChange={commandPaletteOpen.set}
			/>
		</View>
	);
}
