import { Action, ActionPanel, Color, Icon, List, open } from "@raycast/api";
import { useCallback, useEffect, useState } from "react";
import { buildDashboardUrl, buildOpenEditorUrl } from "./lib/deeplink";
import { readPreferences } from "./lib/preferences";
import { type CapRecordingSummary, scanRecordings } from "./lib/recordings";
import {
	getKnownRecordingsDirs,
	readCapStore,
	resolveEffectiveServerUrl,
} from "./lib/store";

export default function RecentRecordingsCommand() {
	const [recordings, setRecordings] = useState<CapRecordingSummary[]>([]);
	const [dashboardUrl, setDashboardUrl] = useState<string>(buildDashboardUrl());
	const [isLoading, setIsLoading] = useState(true);

	const loadRecordings = useCallback(() => {
		setIsLoading(true);
		const preferences = readPreferences();
		const store = readCapStore();
		const serverUrl = resolveEffectiveServerUrl(
			store.general.serverUrl,
			preferences.serverUrl,
		);
		setDashboardUrl(buildDashboardUrl(serverUrl));
		const dirs = getKnownRecordingsDirs(store);
		setRecordings(scanRecordings(dirs, 50));
		setIsLoading(false);
	}, []);

	useEffect(() => {
		loadRecordings();
	}, [loadRecordings]);

	return (
		<List
			isLoading={isLoading}
			searchBarPlaceholder="Search recent Cap recordings..."
		>
			{recordings.length === 0 && !isLoading ? (
				<List.EmptyView
					icon={Icon.Video}
					title="No local Cap recordings found"
					description="Start a recording in Cap Desktop or open your Cap Dashboard to view uploaded videos."
					actions={
						<ActionPanel>
							<Action.OpenInBrowser
								title="Open Cap Dashboard"
								url={dashboardUrl}
							/>
							<Action
								title="Refresh"
								icon={Icon.ArrowClockwise}
								onAction={loadRecordings}
							/>
						</ActionPanel>
					}
				/>
			) : null}

			{recordings.map((rec) => {
				const accessories: List.Item.Accessory[] = [];
				if (rec.inProgress) {
					accessories.push({
						tag: { value: "Recording", color: Color.Red },
					});
				}
				accessories.push({
					tag: {
						value: rec.mode === "studio" ? "Studio" : "Instant",
						color: rec.mode === "studio" ? Color.Purple : Color.Blue,
					},
				});
				if (rec.shareLink) {
					accessories.push({
						tag: { value: "Shared", color: Color.Green },
					});
				}
				accessories.push({
					date: new Date(rec.createdAtMs),
				});

				return (
					<List.Item
						key={rec.projectPath}
						icon={rec.mode === "studio" ? Icon.FilmStrip : Icon.Video}
						title={rec.title}
						subtitle={rec.shareLink ?? "Local recording"}
						accessories={accessories}
						actions={
							<ActionPanel>
								{rec.shareLink ? (
									<>
										<Action.CopyToClipboard
											title="Copy Video URL"
											content={rec.shareLink}
										/>
										<Action.OpenInBrowser
											title="Open Share Link in Browser"
											url={rec.shareLink}
										/>
									</>
								) : null}
								{!rec.inProgress && rec.mode === "studio" ? (
									<Action
										title="Open in Cap Editor"
										icon={Icon.Pencil}
										onAction={() => {
											void open(buildOpenEditorUrl(rec.projectPath));
										}}
									/>
								) : null}
								{!rec.inProgress &&
								rec.mode === "instant" &&
								rec.hasOutputVideo ? (
									<Action
										title="Play Recording"
										icon={Icon.Play}
										onAction={() => {
											void open(buildOpenEditorUrl(rec.projectPath));
										}}
									/>
								) : null}
								<Action.ShowInFinder path={rec.projectPath} />
								<Action.OpenInBrowser
									title="Open Cap Dashboard"
									url={dashboardUrl}
								/>
								<Action
									title="Refresh"
									icon={Icon.ArrowClockwise}
									shortcut={{ modifiers: ["cmd"], key: "r" }}
									onAction={loadRecordings}
								/>
							</ActionPanel>
						}
					/>
				);
			})}
		</List>
	);
}
