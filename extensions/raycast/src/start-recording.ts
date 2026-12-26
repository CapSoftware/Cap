import {
	closeMainWindow,
	type LaunchProps,
	open,
	showHUD,
	showToast,
	Toast,
} from "@raycast/api";
import { buildStartRecordingUrl } from "./lib/deeplink";
import { detectPrimaryDisplayName } from "./lib/macos";
import { ensureCapInstalled, readPreferences } from "./lib/preferences";
import { readCapStore, resolveEffectiveRecordingMode } from "./lib/store";

interface StartRecordingArguments {
	mode?: string;
	display?: string;
}

export default async function command(
	props: LaunchProps<{ arguments: StartRecordingArguments }>,
): Promise<void> {
	if (!(await ensureCapInstalled())) {
		return;
	}

	const preferences = readPreferences();
	const store = readCapStore();

	const effectiveMode = resolveEffectiveRecordingMode(
		store.recording.mode,
		preferences.recordingMode,
		props.arguments?.mode,
	);

	const explicitDisplay =
		props.arguments?.display?.trim() || preferences.defaultDisplay?.trim();
	const displayName = explicitDisplay || (await detectPrimaryDisplayName());

	if (!displayName) {
		await showToast({
			style: Toast.Style.Failure,
			title: "Could not detect a display to record",
			message:
				"Set a Default Display Name in extension preferences (for example, Built-in Retina Display).",
		});
		return;
	}

	const deepLink = buildStartRecordingUrl({
		captureMode: { screen: displayName },
		camera: store.recording.camera,
		micLabel: store.recording.micLabel,
		captureSystemAudio: store.recording.captureSystemAudio,
		mode: effectiveMode,
	});

	await closeMainWindow();
	await open(deepLink);

	const modeLabel = effectiveMode === "studio" ? "Studio" : "Instant";
	await showHUD(`Starting Cap ${modeLabel} recording on ${displayName}`);
}
