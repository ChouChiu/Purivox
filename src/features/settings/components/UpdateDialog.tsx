import { openUrl, Scroll, Text, View } from "nsh";
import { t } from "../../../shared/i18n";
import type { UpdateInfo } from "../../../shared/store";
import { Button, Dialog } from "../../../ui";

export interface UpdateDialogProps {
	open: boolean;
	info: UpdateInfo | null;
	onOpenChange: (open: boolean) => void;
}

/** Displays release notes for an available Purivox update and opens the GitHub release page. */
export function UpdateDialog(props: UpdateDialogProps) {
	const openRelease = () => {
		const url = props.info?.url;
		if (url) {
			void openUrl(url).catch(() => {
				// Ignore openUrl refusals in restricted test hosts.
			});
		}
		props.onOpenChange(false);
	};

	return (
		<Dialog
			open={props.open && props.info !== null}
			onOpenChange={props.onOpenChange}
			title={t("update_title", { version: props.info?.version ?? "" })}
			size="md"
			testID="update-dialog"
			footer={
				<>
					<Button
						variant="secondary"
						label={t("update_later")}
						onPress={() => props.onOpenChange(false)}
					/>
					<Button
						variant="primary"
						icon="external-link"
						label={t("update_open_release")}
						onPress={openRelease}
					/>
				</>
			}
		>
			<Scroll
				class="max-h-64 rounded-(--radius) border border-border bg-muted/35"
				contentClass="p-3"
			>
				<View selectable>
					<Text class="select-text text-sm text-foreground">
						{props.info?.notes.trim() || t("update_notes_empty")}
					</Text>
				</View>
			</Scroll>
		</Dialog>
	);
}
