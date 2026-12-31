import { Scroll, signal, Text, View, windowSize } from "nsh";
import { COMMANDS, formatShortcut } from "../../../shared/commands";
import { basename } from "../../../shared/format";
import { t } from "../../../shared/i18n";
import {
	animateLayoutChange,
	Badge,
	BrandMark,
	Button,
	Card,
	CardContent,
	CardHeader,
	cx,
	Icon,
	IconButton,
	type IconName,
	ListRow,
	MOTION_CLASS,
	Separator,
} from "../../../ui";
import {
	loadRecentSessions,
	type RecentSession,
	recentSessions,
	removeRecentSession,
} from "../state/recentSessions";

export interface HomePageProps {
	onOpenWorkspace: () => void;
	onOpenImport: () => void;
	onDropFiles?: (uris: string[]) => void;
	onOpenSession?: (session: RecentSession) => void;
}

interface StepInfo {
	step: string;
	icon: IconName;
	titleKey: "home_step1_title" | "home_step2_title" | "home_step3_title";
	descKey: "home_step1_desc" | "home_step2_desc" | "home_step3_desc";
	shortcut: string | null;
}

const WORKFLOW_STEPS: readonly StepInfo[] = [
	{
		step: "01",
		icon: "file-audio",
		titleKey: "home_step1_title",
		descKey: "home_step1_desc",
		shortcut: COMMANDS.openStage.shortcut,
	},
	{
		step: "02",
		icon: "music",
		titleKey: "home_step2_title",
		descKey: "home_step2_desc",
		shortcut: COMMANDS.addSources.shortcut,
	},
	{
		step: "03",
		icon: "audio-waveform",
		titleKey: "home_step3_title",
		descKey: "home_step3_desc",
		shortcut: COMMANDS.isolateVocals.shortcut,
	},
];

function formatSessionSubtitle(session: RecentSession): string {
	const count = session.sourcePaths.length;
	const firstSource = session.sourcePaths[0]
		? basename(session.sourcePaths[0])
		: "";
	if (count === 0) return t("sources_empty_title");
	if (count === 1) return firstSource;
	return `${firstSource} (+${count - 1})`;
}

/**
 * Quiet studio launchpad: brand identity, one-click resume card for the latest session,
 * interactive drag-and-drop entry point, recent sessions list, and 3-step pipeline guide.
 */
export function HomePage(props: HomePageProps) {
	const dragging = signal(false);
	const wide = () => windowSize().width >= 680;

	void loadRecentSessions();

	const latestSession = (): RecentSession | null => recentSessions()[0] ?? null;

	return (
		<Scroll
			class={cx("flex-1 bg-background", MOTION_CLASS.theme)}
			contentClass="items-center p-6"
		>
			<View class="w-full max-w-3xl gap-6">
				<View class="flex-row items-center gap-4">
					<BrandMark size={44} />
					<View class="min-w-0 flex-1 gap-1">
						{/* biome-ignore lint/a11y/useValidAriaRole: NSH uses AccessibilityRole "header" for page titles */}
						<Text role="header" class="text-xl font-semibold text-foreground">
							{t("home_greeting")}
						</Text>
						<Text class="text-sm text-muted-foreground">{t("home_intro")}</Text>
					</View>
				</View>

				{/* Quick Resume banner for the most recent session */}
				<If when={latestSession()}>
					{(latest) => (
						<Card testID="home-resume-card">
							<View class="flex-row flex-wrap items-center justify-between gap-3 px-4 py-3">
								<View class="min-w-48 flex-1 flex-row items-center gap-3">
									<View class="size-9 shrink-0 items-center justify-center rounded-(--radius) bg-accent">
										<Icon name="clock" size={16} color="accent-foreground" />
									</View>
									<View class="min-w-0 flex-1 gap-0.5">
										<View class="min-w-0 flex-row items-center gap-2">
											<Text class="min-w-0 shrink truncate text-sm font-medium text-foreground">
												{basename(latest().stagePath)}
											</Text>
											<Badge
												label={t("home_resume_sources", {
													count: latest().sourcePaths.length,
												})}
												variant="neutral"
												class="shrink-0"
											/>
										</View>
										<Text class="truncate text-xs text-muted-foreground">
											{formatSessionSubtitle(latest())}
										</Text>
									</View>
								</View>
								<Button
									variant="primary"
									size="sm"
									icon="arrow-right"
									label={t("home_resume_session")}
									class="shrink-0"
									testID="home-resume-btn"
									onPress={() => props.onOpenSession?.(latest())}
								/>
							</View>
						</Card>
					)}
				</If>

				<Card>
					<CardContent class="p-5">
						<View
							testID="home-dropzone"
							onFileDragEnter={() => dragging.set(true)}
							onFileDragLeave={() => dragging.set(false)}
							onFileDrop={(e) => {
								dragging.set(false);
								if (e.uris.length > 0) {
									props.onDropFiles?.(e.uris);
								}
							}}
							class={cx(
								"items-center gap-4 rounded-(--radius) border border-dashed px-6 py-8",
								MOTION_CLASS.dropzone,
								dragging()
									? "border-primary bg-accent"
									: "border-border bg-well/70",
							)}
						>
							<View
								class={cx(
									"size-12 items-center justify-center rounded-(--radius-lg) border",
									MOTION_CLASS.dropzone,
									dragging()
										? "-translate-y-1 scale-105 border-primary bg-card shadow-sm"
										: "border-border bg-card",
								)}
							>
								<Icon name="upload" size={22} color="primary" />
							</View>
							<View class="items-center gap-1">
								<Text class="text-base font-semibold text-foreground">
									{t("home_drop_title")}
								</Text>
								<Text class="max-w-md text-center text-xs text-muted-foreground">
									{t("home_drop_multi_hint")}
								</Text>
							</View>
							<View class="flex-row flex-wrap items-center justify-center gap-2 pt-1">
								<Button
									variant="primary"
									size="lg"
									icon="plus"
									label={t("import_audio")}
									testID="home-import-audio"
									onPress={props.onOpenImport}
								/>
								<Button
									variant="secondary"
									size="lg"
									icon="arrow-right"
									label={t("home_open_mr")}
									testID="home-open-workspace"
									onPress={props.onOpenWorkspace}
								/>
							</View>
						</View>
					</CardContent>
				</Card>

				{/* Recent Sessions list */}
				<If when={recentSessions().length > 0}>
					<Card testID="home-recent-sessions-card">
						<CardHeader
							title={t("home_recent_sessions")}
							trailing={
								<Badge
									label={String(recentSessions().length)}
									variant="neutral"
									mono
								/>
							}
						/>
						<CardContent class="gap-1 pt-0">
							<Each of={recentSessions()} key={(item) => item.id}>
								{(session) => (
									<ListRow
										icon="clock"
										title={basename(session().stagePath)}
										subtitle={formatSessionSubtitle(session())}
										onPress={() => props.onOpenSession?.(session())}
										trailing={
											<View class="flex-row items-center gap-1.5">
												<Badge
													label={String(session().sourcePaths.length)}
													variant="neutral"
													mono
												/>
												<IconButton
													icon="x"
													size="xs"
													variant="ghost"
													accessibilityLabel={t("sources_remove")}
													onPress={() => {
														animateLayoutChange("fast");
														removeRecentSession(session().id);
													}}
												/>
											</View>
										}
									/>
								)}
							</Each>
						</CardContent>
					</Card>
				</If>

				<View class="gap-3">
					<View class="gap-0.5">
						{/* biome-ignore lint/a11y/useValidAriaRole: NSH uses AccessibilityRole "header" for section headings */}
						<Text role="header" class="text-sm font-semibold text-foreground">
							{t("home_choose_title")}
						</Text>
						<Text class="text-xs text-muted-foreground">
							{t("home_choose_hint")}
						</Text>
					</View>

					<Card>
						<View class={wide() ? "flex-row items-stretch" : "flex-col"}>
							<Each of={WORKFLOW_STEPS} key={(step) => step.titleKey}>
								{(step, index) => (
									<>
										<If when={index() > 0}>
											<Separator
												orientation={wide() ? "vertical" : "horizontal"}
											/>
										</If>
										<View
											class={cx(
												"flex-1 gap-2 p-4 hover:bg-muted/35",
												MOTION_CLASS.row,
											)}
										>
											<View class="flex-row items-center justify-between gap-2">
												<View class="flex-row items-center gap-2">
													<View class="size-8 items-center justify-center rounded-(--radius) bg-accent">
														<Icon
															name={step().icon}
															size={16}
															color="accent-foreground"
														/>
													</View>
													<Badge label={step().step} variant="neutral" mono />
												</View>
												<If when={step().shortcut}>
													{(sc) => (
														<View class="rounded-(--radius-inset) border border-border bg-muted px-1.5 py-0.5">
															<Text class="text-xs font-medium tabular-nums text-muted-foreground">
																{formatShortcut(sc())}
															</Text>
														</View>
													)}
												</If>
											</View>
											<Text class="text-sm font-medium text-foreground">
												{t(step().titleKey)}
											</Text>
											<Text class="text-xs text-muted-foreground">
												{t(step().descKey)}
											</Text>
										</View>
									</>
								)}
							</Each>
						</View>
					</Card>
				</View>
			</View>
		</Scroll>
	);
}
