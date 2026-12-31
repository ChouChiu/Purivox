import { ErrorBoundary, mount, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import "./assets/fonts/MiSans-Bold.otf";
import "./assets/fonts/MiSans-Medium.otf";
import "./assets/fonts/MiSans-Regular.otf";
import "./assets/fonts/MiSans-Semibold.otf";
import { AppShell } from "./src/app";
import { t } from "./src/shared/i18n";
import { loadSettings } from "./src/shared/store";
import {
	Button,
	Card,
	CardContent,
	cx,
	Icon,
	MOTION_CLASS,
	ThemeRingOverlay,
	ToastHost,
} from "./src/ui";

function AppErrorFallback(props: { error: unknown; reset: () => void }) {
	const message = () =>
		props.error instanceof Error ? props.error.message : String(props.error);

	return (
		<View class="flex-1 items-center justify-center bg-background p-6">
			<Card class="w-full max-w-md">
				<CardContent class="items-center gap-4 p-6">
					<View class="size-10 items-center justify-center rounded-(--radius-lg) bg-destructive/10">
						<Icon name="alert-circle" size={20} color="destructive" />
					</View>
					<View class="items-center gap-1">
						<Text class="text-base font-semibold text-foreground">
							{t("crash_title")}
						</Text>
						<Text class="text-center text-xs text-muted-foreground">
							{message()}
						</Text>
					</View>
					<Button
						variant="primary"
						label={t("web_retry")}
						onPress={props.reset}
					/>
				</CardContent>
			</Card>
		</View>
	);
}

function App() {
	void loadSettings();

	return (
		<View
			class={cx("relative min-h-0 flex-1 bg-background", MOTION_CLASS.theme)}
		>
			<ErrorBoundary
				fallback={(error, reset) => (
					<AppErrorFallback error={error} reset={reset} />
				)}
			>
				<AppShell />
			</ErrorBoundary>
			<ThemeRingOverlay />
			<ToastHost />
		</View>
	);
}

mount(() => (
	<Window
		id="main"
		title="Purivox"
		minSize={{ width: 480, height: 520 }}
		titleBar={{ style: "hidden", height: 40 }}
	>
		{App}
	</Window>
));
