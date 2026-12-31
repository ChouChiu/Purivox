import { cleanup, effect, Scroll, View, windowSize } from "nsh";
import { t } from "../../../shared/i18n";
import { inspectorWidth, setInspectorWidth } from "../../../shared/store";
import { cx, MOTION_CLASS, SplitPane, SplitPaneGroup } from "../../../ui";
import { type FetchTarget, studioStore } from "../state/studioStore";
import { InputsPanel } from "./InputsPanel";
import { ParamsPanel } from "./ParamsPanel";
import { PreviewDeck } from "./PreviewDeck";
import { StatusBar } from "./StatusBar";
import { TelemetryStrip } from "./TelemetryStrip";
import { TimelineInspector } from "./TimelineInspector";

export interface StudioPageProps {
	/** Whether Studio is the active visible section (gates Studio-only keyboard shortcuts). */
	active?: boolean;
	onOpenFetch?: (target: FetchTarget) => void;
	onRecordSession?: (stagePath: string, sourcePaths: string[]) => void;
}

const WIDE_BREAKPOINT = 1024;

/**
 * Responsive Vocal Isolation Studio workspace.
 * - `>= 1024pt`: draggable `SplitPaneGroup` with persisted left inspector width (`280..460pt`,
 *   default `340pt`) + flexible right studio canvas (`StatusBar`, `TimelineInspector`,
 *   `TelemetryStrip`, and `PreviewDeck`).
 * - `< 1024pt`: scrollable single-column task stack with bottom-docked `PreviewDeck`.
 */
export function StudioPage(props: StudioPageProps) {
	const isWide = () => windowSize().width >= WIDE_BREAKPOINT;

	effect(() => {
		studioStore.setSessionRecorder(props.onRecordSession ?? null);
	});
	cleanup(() => {
		studioStore.setSessionRecorder(null);
		studioStore.resetPreviewStore();
	});

	return (
		<View
			testID="studio-page"
			class={cx("min-h-0 flex-1 bg-background", MOTION_CLASS.theme)}
		>
			<If
				when={isWide()}
				else={
					<View class={cx("min-h-0 flex-1 bg-background", MOTION_CLASS.theme)}>
						<Scroll class="min-h-0 flex-1">
							<View class="gap-3 px-3 pt-1.5 pb-3">
								<InputsPanel onOpenFetch={props.onOpenFetch} />
								<ParamsPanel />
								<StatusBar />
								<TimelineInspector active={props.active} />
								<TelemetryStrip />
							</View>
						</Scroll>
						<View
							class={cx(
								"shrink-0 bg-background px-3 pt-1 pb-5",
								MOTION_CLASS.theme,
							)}
						>
							<PreviewDeck active={props.active} />
						</View>
					</View>
				}
			>
				<View
					class={cx(
						"min-h-0 flex-1 bg-background px-3 pt-1.5",
						MOTION_CLASS.theme,
					)}
				>
					<SplitPaneGroup
						axis="horizontal"
						handleAccessibilityLabel={t("studio_resize_inspector")}
						testID="studio-split-group"
						onResize={(sizes) => {
							if (typeof sizes[0] === "number" && sizes[0] > 0) {
								setInspectorWidth(sizes[0]);
							}
						}}
					>
						<SplitPane
							fixed
							size={inspectorWidth()}
							minSize={280}
							maxSize={460}
							testID="studio-inspector-pane"
							class="pr-1.5"
						>
							<Scroll
								class="min-h-0 flex-1"
								contentClass="min-h-full flex-col gap-3 pr-1.5 pb-3"
							>
								<InputsPanel onOpenFetch={props.onOpenFetch} />
								<ParamsPanel />
							</Scroll>
						</SplitPane>

						<SplitPane minSize={420} testID="studio-canvas-pane" class="pl-1.5">
							<View class="min-h-0 min-w-0 flex-1 gap-3 pb-3">
								<StatusBar />
								<TimelineInspector active={props.active} />
								<TelemetryStrip />
								<PreviewDeck active={props.active} />
							</View>
						</SplitPane>
					</SplitPaneGroup>
				</View>
			</If>
		</View>
	);
}
