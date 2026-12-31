import { colorScheme, Scroll, setColorScheme, signal, Text, View } from "nsh";
import {
	Alert,
	Badge,
	Button,
	Card,
	CardContent,
	CardHeader,
	Checkbox,
	CommandPalette,
	Dialog,
	EmptyState,
	Field,
	IconButton,
	ListRow,
	Menu,
	MenuItem,
	MenuSeparator,
	Popover,
	Progress,
	SearchInput,
	SegmentedControl,
	Select,
	Separator,
	Sheet,
	Skeleton,
	Slider,
	Spinner,
	SplitPane,
	SplitPaneGroup,
	Submenu,
	Switch,
	Tabs,
	ToastHost,
	Tooltip,
	toast,
} from "./index";

/**
 * Interactive component gallery displaying every `src/ui/` component in its
 * variants, sizes, and states across light and dark appearances.
 */
export function Gallery() {
	const presses = signal(0);
	const text = signal("stage_live.wav");
	const query = signal("");
	const checked = signal(true);
	const switched = signal(false);
	const strength = signal(75);
	const selectedTrack = signal<string | null>("vocal");
	const activeTab = signal<"timeline" | "sources">("timeline");
	const segment = signal<"vocal" | "backing" | "both">("vocal");
	const dialogOpen = signal(false);
	const sheetOpen = signal(false);
	const popoverOpen = signal(false);
	const paletteOpen = signal(false);
	const lastMenuAction = signal("none");
	const lastPaletteAction = signal("none");

	return (
		<View class="flex-1 bg-background text-foreground">
			<Scroll class="flex-1" contentClass="gap-5 p-5">
				<View class="flex-row items-center justify-between gap-3">
					<View class="gap-0.5">
						{/* biome-ignore lint/a11y/useValidAriaRole: NSH uses AccessibilityRole "header" for page titles */}
						<Text role="header" class="text-xl font-semibold text-foreground">
							Purivox UI Gallery
						</Text>
						<Text class="text-xs text-muted-foreground">
							Shadcn-inspired NSH component layer on nsh/base
						</Text>
					</View>
					<Button
						variant="outline"
						size="sm"
						icon={colorScheme() === "dark" ? "sun" : "moon"}
						label={colorScheme() === "dark" ? "Light mode" : "Dark mode"}
						onPress={() =>
							setColorScheme(colorScheme() === "dark" ? "light" : "dark")
						}
					/>
				</View>

				<Card>
					<CardHeader
						title="Buttons"
						description={`Press count: ${presses()}`}
					/>
					<CardContent>
						<View class="flex-row flex-wrap items-center gap-2">
							<Button
								variant="primary"
								icon="play"
								label="Isolate vocals"
								onPress={() => presses.update((n) => n + 1)}
							/>
							<Button
								variant="secondary"
								icon="refresh"
								label="Find songs"
								onPress={() => presses.update((n) => n + 1)}
							/>
							<Button
								variant="outline"
								label="Outline"
								onPress={() => presses.update((n) => n + 1)}
							/>
							<Button
								variant="ghost"
								label="Ghost"
								onPress={() => presses.update((n) => n + 1)}
							/>
							<Button
								variant="destructive"
								icon="trash"
								label="Delete"
								onPress={() => presses.update((n) => n + 1)}
							/>
							<Button variant="secondary" label="Disabled" disabled />
							<Button variant="primary" label="Loading" loading />
							<IconButton
								icon="settings"
								accessibilityLabel="Settings"
								tooltip={<Tooltip label="Open settings" shortcut="Ctrl+," />}
								onPress={() => presses.update((n) => n + 1)}
							/>
						</View>
						<View class="flex-row items-center gap-2">
							<Badge label="Neutral" />
							<Badge label="Vocal" variant="primary" />
							<Badge label="Ready" variant="success" />
							<Badge label="Clip" variant="warning" />
							<Badge label="Error" variant="destructive" />
						</View>
					</CardContent>
				</Card>

				<Card>
					<CardHeader title="Inputs & Selection Controls" />
					<CardContent>
						<Field
							label="Output file"
							value={text()}
							onChange={text.set}
							help="Saved as WAV matching stage sample rate"
							mono
						/>
						<SearchInput
							value={query()}
							onChange={query.set}
							placeholder="Search tracks..."
							accessibilityLabel="Search tracks"
						/>
						<View class="flex-row flex-wrap items-center gap-4">
							<Checkbox
								checked={checked()}
								onChange={checked.set}
								label="Process clip"
							/>
							<Switch
								checked={switched()}
								onChange={switched.set}
								label="Cancel every source"
							/>
						</View>
						<View class="gap-1.5">
							<Text class="text-xs tabular-nums text-muted-foreground">
								Strength: {strength()}%
							</Text>
							<Slider
								value={strength()}
								onChange={strength.set}
								accessibilityLabel="Cancellation strength"
							/>
						</View>
						<Select
							accessibilityLabel="Export track"
							value={selectedTrack()}
							onChange={selectedTrack.set}
							items={[
								{ value: "vocal", title: "Vocal only" },
								{ value: "backing", title: "Backing track only" },
								{ value: "both", title: "Vocal and backing track" },
							]}
						/>
						<Text class="text-xs text-muted-foreground">
							Selected: {selectedTrack() ?? "none"} · Switch:{" "}
							{switched() ? "on" : "off"} · Check: {checked() ? "yes" : "no"}
						</Text>
					</CardContent>
				</Card>

				<Card>
					<CardHeader title="Tabs, Overlays & Feedback" />
					<CardContent>
						<Tabs
							value={activeTab()}
							onChange={activeTab.set}
							accessibilityLabel="Workspace tabs"
							items={[
								{ value: "timeline", label: "Timeline", badge: "4" },
								{ value: "sources", label: "Sources", badge: "2" },
							]}
						/>
						<Text class="text-xs text-muted-foreground">
							Active tab: {activeTab()}
						</Text>
						<SegmentedControl
							value={segment()}
							onChange={segment.set}
							accessibilityLabel="Preview stem"
							items={[
								{ value: "vocal", label: "Live vocal" },
								{ value: "backing", label: "Backing" },
								{ value: "both", label: "Both" },
							]}
						/>
						<Text class="text-xs text-muted-foreground">
							Active segment: {segment()}
						</Text>

						<Separator />

						<View class="flex-row flex-wrap items-center gap-2">
							<Button
								variant="outline"
								label="Open dialog"
								onPress={() => dialogOpen.set(true)}
							/>
							<Button
								variant="outline"
								label="Open sheet"
								onPress={() => sheetOpen.set(true)}
							/>
							<Popover
								open={popoverOpen()}
								onOpenChange={popoverOpen.set}
								trigger={<Button variant="outline" label="Open popover" />}
							>
								<View class="gap-2">
									<Text class="text-sm font-medium text-popover-foreground">
										Popover content
									</Text>
									<Text class="text-xs text-muted-foreground">
										Anchored to its trigger.
									</Text>
								</View>
							</Popover>
							<Menu
								trigger={
									<Button
										variant="outline"
										label="Open menu"
										trailingIcon="chevron-down"
									/>
								}
							>
								<MenuItem
									label="Reveal in folder"
									icon="folder-open"
									onSelect={() => lastMenuAction.set("reveal")}
								/>
								<Submenu label="Appearance" icon="sun">
									<MenuItem
										label="Light"
										onSelect={() => lastMenuAction.set("light")}
									/>
									<MenuItem
										label="Dark"
										onSelect={() => lastMenuAction.set("dark")}
									/>
								</Submenu>
								<MenuSeparator />
								<MenuItem
									label="Remove"
									icon="trash"
									destructive
									onSelect={() => lastMenuAction.set("remove")}
								/>
							</Menu>
							<Button
								variant="secondary"
								label="Show toast"
								onPress={() =>
									toast.success("Export complete", "Saved stage_live_vocal.wav")
								}
							/>
							<Button
								variant="outline"
								label="Open palette"
								onPress={() => paletteOpen.set(true)}
							/>
						</View>
						<Text class="text-xs text-muted-foreground">
							Menu action: {lastMenuAction()} · Palette: {lastPaletteAction()}
						</Text>

						<View class="h-16 rounded-(--radius) border border-border bg-well p-2">
							<SplitPaneGroup
								axis="horizontal"
								handleAccessibilityLabel="Resize split panes"
								testID="gallery-split-group"
							>
								<SplitPane size={140} minSize={80} maxSize={220} fixed>
									<View class="h-full items-center justify-center rounded-(--radius-inset) bg-card px-2">
										<Text class="text-xs text-foreground">Left pane</Text>
									</View>
								</SplitPane>
								<SplitPane minSize={120}>
									<View class="h-full items-center justify-center rounded-(--radius-inset) bg-card px-2">
										<Text class="text-xs text-foreground">Right pane</Text>
									</View>
								</SplitPane>
							</SplitPaneGroup>
						</View>

						<Progress value={68} accessibilityLabel="Job progress" />
						<Alert
							variant="info"
							title="Whole-file path"
							description="One source matches the full recording length."
						/>
						<View class="flex-row items-center gap-3">
							<Spinner />
							<Skeleton class="h-4 w-36" />
						</View>
						<ListRow
							icon="music"
							title="song_source_01.flac"
							subtitle="03:42 · 48 kHz · 24-bit"
							selected
						/>
						<EmptyState
							icon="audio-waveform"
							title="No matches yet"
							description="Run Find songs to inspect segments on the timeline."
						/>
					</CardContent>
				</Card>
			</Scroll>

			<Dialog
				open={dialogOpen()}
				onOpenChange={dialogOpen.set}
				title="Fetch audio"
				description="Paste a link or search keywords."
				footer={
					<>
						<Button
							variant="secondary"
							label="Close"
							onPress={() => dialogOpen.set(false)}
						/>
						<Button
							variant="primary"
							label="Use selected"
							onPress={() => dialogOpen.set(false)}
						/>
					</>
				}
			>
				<Text class="text-sm text-popover-foreground">Dialog body content</Text>
			</Dialog>

			<Sheet open={sheetOpen()} onOpenChange={sheetOpen.set} title="Inspector">
				<Text class="text-sm text-popover-foreground">Sheet body content</Text>
			</Sheet>

			<CommandPalette
				open={paletteOpen()}
				onOpenChange={paletteOpen.set}
				items={[
					{
						id: "isolate",
						label: "Run vocal isolation",
						group: "Actions",
						keywords: ["run", "vocal"],
					},
					{
						id: "theme",
						label: "Switch color theme",
						group: "View",
						keywords: ["dark", "light"],
					},
				]}
				iconsById={{ isolate: "sparkles", theme: "sun" }}
				placeholder="Search commands…"
				emptyText="No matching command"
				hintText="Press Enter to select"
				accessibilityLabel="Gallery command palette"
				testID="gallery-command-palette"
				onSelect={(id) => lastPaletteAction.set(id)}
			/>

			<ToastHost />
		</View>
	);
}
