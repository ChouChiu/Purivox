import type { JSX } from "nsh";
import { platform, Scroll, signal, Text, View } from "nsh";
import {
	downloadsNative,
	purivoxNative,
} from "../../../shared/audio/nativeClient";
import {
	COOKIE_BROWSERS,
	COOKIE_KEYRINGS,
	type CookieBrowser,
	type CookieKeyring,
} from "../../../shared/audio/types";
import { SUPPORTED_LOCALES, t } from "../../../shared/i18n";
import {
	checkUpdatesOnStartup,
	cookieBrowser,
	cookieKeyring,
	LOG_LEVELS,
	type LogLevel,
	language,
	logLevel,
	mediaUserTokenSaved,
	setCheckUpdatesOnStartup,
	setCookieBrowser,
	setCookieKeyring,
	setLanguage,
	setLogLevel,
	setMediaUserTokenConfigured,
	setThemeMode,
	setWrapperLiteUrl,
	type ThemeMode,
	themeMode,
	updateChecking,
	updateError,
	updateInfo,
	wrapperLiteUrl,
} from "../../../shared/store";
import {
	Alert,
	Badge,
	Button,
	Card,
	cx,
	Input,
	MOTION_CLASS,
	SegmentedControl,
	Select,
	Separator,
	Switch,
} from "../../../ui";
import { checkForUpdates } from "../services/updateChecker";
import { UpdateDialog } from "./UpdateDialog";

const BROWSER_LABELS: Record<CookieBrowser, string> = {
	none: "",
	chrome: "Chrome",
	chromium: "Chromium",
	edge: "Microsoft Edge",
	firefox: "Firefox",
	brave: "Brave",
	safari: "Safari",
	opera: "Opera",
	vivaldi: "Vivaldi",
	whale: "Whale",
};

const KEYRING_LABELS: Record<CookieKeyring, string> = {
	auto: "",
	gnomeKeyring: "GNOME Keyring",
	kwallet6: "KWallet 6",
	kwallet5: "KWallet 5",
	kwallet: "KWallet",
	basicText: "Basic Text",
};

interface SettingRowProps {
	title: string;
	description?: string;
	control: JSX.Element;
}

function SettingRow(props: SettingRowProps) {
	return (
		<View class="flex-row flex-wrap items-center justify-between gap-3 px-4 py-3.5">
			<View class="min-w-44 flex-1 gap-0.5">
				<Text class="text-sm font-medium text-foreground">{props.title}</Text>
				<If when={props.description}>
					{(desc) => (
						<Text class="text-xs text-muted-foreground">{desc()}</Text>
					)}
				</If>
			</View>
			<View class="shrink-0">{props.control}</View>
		</View>
	);
}

/** Clean grouped settings screen (General, Downloads, Diagnostics, Updates). */
export function SettingsPage() {
	const updateDialogOpen = signal(false);
	const tokenDraft = signal("");
	const tokenBusy = signal(false);
	const tokenError = signal<string | null>(null);
	const installed = () => purivoxNative.version();

	const handleSaveToken = async () => {
		const token = tokenDraft().trim();
		if (!token) {
			tokenError.set(t("media_user_token_required"));
			return;
		}
		tokenBusy.set(true);
		tokenError.set(null);
		try {
			await downloadsNative.setMediaUserToken(token);
			setMediaUserTokenConfigured(true);
			tokenDraft.set("");
		} catch (err) {
			tokenError.set(err instanceof Error ? err.message : String(err));
		} finally {
			tokenBusy.set(false);
		}
	};

	const handleClearToken = async () => {
		tokenBusy.set(true);
		tokenError.set(null);
		try {
			await downloadsNative.clearMediaUserToken();
			setMediaUserTokenConfigured(false);
		} catch (err) {
			tokenError.set(err instanceof Error ? err.message : String(err));
		} finally {
			tokenBusy.set(false);
		}
	};

	const handleCheckUpdates = async () => {
		const hasUpdate = await checkForUpdates(false);
		if (hasUpdate) updateDialogOpen.set(true);
	};

	return (
		<Scroll
			class={cx("flex-1 bg-background", MOTION_CLASS.theme)}
			contentClass="items-center p-6"
		>
			<View class="w-full max-w-2xl gap-6">
				{/* biome-ignore lint/a11y/useValidAriaRole: NSH uses AccessibilityRole "header" for page titles */}
				<Text role="header" class="text-xl font-semibold text-foreground">
					{t("nav_settings")}
				</Text>

				{/* General */}
				<View class="gap-2">
					{/* biome-ignore lint/a11y/useValidAriaRole: NSH uses AccessibilityRole "header" for section headings */}
					<Text role="header" class="text-xs font-medium text-muted-foreground">
						{t("settings_section_general")}
					</Text>
					<Card>
						<SettingRow
							title={t("lang_label")}
							control={
								<Select
									accessibilityLabel={t("lang_label")}
									testID="settings-language"
									class="w-44"
									value={language()}
									onChange={(value) => {
										if (value)
											setLanguage(
												value as (typeof SUPPORTED_LOCALES)[number]["code"],
											);
									}}
									items={SUPPORTED_LOCALES.map((item) => ({
										value: item.code,
										title: item.label,
									}))}
								/>
							}
						/>
						<Separator />
						<SettingRow
							title={t("theme_label")}
							control={
								<SegmentedControl<ThemeMode>
									accessibilityLabel={t("theme_label")}
									testID="settings-theme"
									size="sm"
									value={themeMode()}
									onChange={setThemeMode}
									items={[
										{ value: "system", label: t("theme_auto") },
										{ value: "light", label: t("theme_light") },
										{ value: "dark", label: t("theme_dark") },
									]}
								/>
							}
						/>
					</Card>
				</View>

				{/* Downloads (desktop yt-dlp cookies only) */}
				<If when={platform.os !== "web"}>
					<View class="gap-2">
						{/* biome-ignore lint/a11y/useValidAriaRole: NSH uses AccessibilityRole "header" for section headings */}
						<Text
							role="header"
							class="text-xs font-medium text-muted-foreground"
						>
							{t("settings_section_downloads")}
						</Text>
						<Card>
							<SettingRow
								title={t("cookies_label")}
								description={t("cookies_description")}
								control={
									<Select
										accessibilityLabel={t("cookies_label")}
										testID="settings-cookies"
										class="w-44"
										value={cookieBrowser()}
										onChange={(value) => {
											if (value) setCookieBrowser(value as CookieBrowser);
										}}
										items={COOKIE_BROWSERS.map((choice) => ({
											value: choice,
											title:
												choice === "none"
													? t("cookies_none")
													: BROWSER_LABELS[choice],
										}))}
									/>
								}
							/>
							<If when={platform.os === "linux"}>
								<Separator />
								<SettingRow
									title={t("cookies_keyring_label")}
									description={t("cookies_keyring_description")}
									control={
										<Select
											accessibilityLabel={t("cookies_keyring_label")}
											testID="settings-keyring"
											class="w-44"
											disabled={cookieBrowser() === "none"}
											value={cookieKeyring()}
											onChange={(value) => {
												if (value) setCookieKeyring(value as CookieKeyring);
											}}
											items={COOKIE_KEYRINGS.map((choice) => ({
												value: choice,
												title:
													choice === "auto"
														? t("cookies_keyring_auto")
														: KEYRING_LABELS[choice],
											}))}
										/>
									}
								/>
							</If>
							<Separator />
							<SettingRow
								title={t("wrapper_lite_url_label")}
								description={t("wrapper_lite_url_description")}
								control={
									<Input
										value={wrapperLiteUrl()}
										placeholder="http://127.0.0.1:12340"
										accessibilityLabel={t("wrapper_lite_url_label")}
										testID="settings-wrapper-lite-url"
										class="w-64"
										onChange={setWrapperLiteUrl}
									/>
								}
							/>
							<Separator />
							<SettingRow
								title={t("media_user_token_label")}
								description={t("media_user_token_description")}
								control={
									<View class="items-end gap-2">
										<View class="flex-row items-center gap-2">
											<Input
												masked
												value={tokenDraft()}
												placeholder={
													mediaUserTokenSaved()
														? t("media_user_token_placeholder_saved")
														: t("media_user_token_placeholder")
												}
												accessibilityLabel={t("media_user_token_label")}
												testID="settings-media-user-token"
												class="w-56"
												onChange={tokenDraft.set}
												onSubmit={() => void handleSaveToken()}
											/>
											<Button
												variant="secondary"
												size="sm"
												disabled={
													tokenBusy() || tokenDraft().trim().length === 0
												}
												label={t("media_user_token_save")}
												onPress={() => void handleSaveToken()}
												testID="settings-media-user-token-save"
											/>
										</View>
										<View class="flex-row items-center gap-2">
											<Badge
												label={
													mediaUserTokenSaved()
														? t("media_user_token_saved")
														: t("media_user_token_not_saved")
												}
												variant={mediaUserTokenSaved() ? "success" : "neutral"}
											/>
											<If when={mediaUserTokenSaved()}>
												<Button
													variant="outline"
													size="sm"
													icon="trash"
													disabled={tokenBusy()}
													label={t("media_user_token_clear")}
													onPress={() => void handleClearToken()}
													testID="settings-media-user-token-clear"
												/>
											</If>
										</View>
										<If when={tokenError()}>
											{(message) => (
												<Text class="max-w-72 text-xs text-destructive">
													{message()}
												</Text>
											)}
										</If>
									</View>
								}
							/>
						</Card>
					</View>
				</If>

				{/* Diagnostics */}
				<View class="gap-2">
					{/* biome-ignore lint/a11y/useValidAriaRole: NSH uses AccessibilityRole "header" for section headings */}
					<Text role="header" class="text-xs font-medium text-muted-foreground">
						{t("settings_section_diagnostics")}
					</Text>
					<Card>
						<SettingRow
							title={t("log_level_label")}
							description={t("log_level_description")}
							control={
								<Select
									accessibilityLabel={t("log_level_label")}
									testID="settings-log-level"
									class="w-36"
									value={logLevel()}
									onChange={(value) => {
										if (value) setLogLevel(value as LogLevel);
									}}
									items={LOG_LEVELS.map((level) => ({
										value: level,
										title: level,
									}))}
								/>
							}
						/>
					</Card>
				</View>

				{/* Updates */}
				<View class="gap-2">
					{/* biome-ignore lint/a11y/useValidAriaRole: NSH uses AccessibilityRole "header" for section headings */}
					<Text role="header" class="text-xs font-medium text-muted-foreground">
						{t("settings_section_updates")}
					</Text>
					<Card>
						<SettingRow
							title={t("update_check")}
							description={t("update_check_description")}
							control={
								<Switch
									checked={checkUpdatesOnStartup()}
									onChange={setCheckUpdatesOnStartup}
									accessibilityLabel={t("update_check")}
									testID="settings-update-startup"
								/>
							}
						/>
						<Separator />
						<SettingRow
							title={t("update_now")}
							description={
								updateChecking()
									? t("update_checking")
									: t("update_installed", { version: installed() })
							}
							control={
								<View class="flex-row items-center gap-2">
									<If when={updateInfo()}>
										{(info) => (
											<Badge label={`v${info().version}`} variant="primary" />
										)}
									</If>
									<Button
										variant="secondary"
										size="sm"
										icon="refresh"
										loading={updateChecking()}
										label={t("update_now_button")}
										testID="settings-check-updates"
										onPress={() => void handleCheckUpdates()}
									/>
								</View>
							}
						/>
						<If when={updateError()}>
							{(err) => (
								<View class="px-4 pb-3.5">
									<Alert
										variant="destructive"
										description={t("update_failed", { msg: err() })}
									/>
								</View>
							)}
						</If>
					</Card>
				</View>
			</View>

			<UpdateDialog
				open={updateDialogOpen()}
				info={updateInfo()}
				onOpenChange={updateDialogOpen.set}
			/>
		</Scroll>
	);
}
