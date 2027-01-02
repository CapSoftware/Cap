import {
	Clipboard,
	closeMainWindow,
	open,
	showHUD,
	showToast,
	Toast,
} from "@raycast/api";
import { buildStopRecordingUrl } from "./lib/deeplink";
import { isCapShareUrl } from "./lib/macos";
import { ensureCapInstalled, readPreferences } from "./lib/preferences";
import { captureRecordingSnapshot, waitForStopOutcome } from "./lib/recordings";
import {
	getKnownRecordingsDirs,
	readCapStore,
	resolveEffectiveServerUrl,
} from "./lib/store";

export default async function command(): Promise<void> {
	if (!(await ensureCapInstalled())) {
		return;
	}

	const preferences = readPreferences();
	const copyVideoUrl = preferences.copyVideoUrlOnStop !== false;
	const store = readCapStore();
	const serverUrl = resolveEffectiveServerUrl(
		store.general.serverUrl,
		preferences.serverUrl,
	);
	const recordingsDirs = getKnownRecordingsDirs(store);

	const beforeSnapshot = copyVideoUrl
		? captureRecordingSnapshot(recordingsDirs)
		: null;
	const initialClipboard = copyVideoUrl
		? await Clipboard.readText().catch(() => undefined)
		: undefined;
	const startedAtMs = Date.now();

	await closeMainWindow();

	try {
		await open(buildStopRecordingUrl());
	} catch (error) {
		await showToast({
			style: Toast.Style.Failure,
			title: "Failed to stop Cap recording",
			message: error instanceof Error ? error.message : String(error),
		});
		return;
	}

	if (!copyVideoUrl || !beforeSnapshot) {
		await showHUD("Requested Cap to stop recording");
		return;
	}

	const outcome = await waitForStopOutcome({
		directories: recordingsDirs,
		before: beforeSnapshot,
		startedAtMs,
		timeoutMs: 30_000,
		pollIntervalMs: 400,
		readClipboard: () => Clipboard.readText(),
		initialClipboard,
		isShareUrl: (value) => isCapShareUrl(value, serverUrl),
	});

	if (outcome.status === "copied") {
		await Clipboard.copy(outcome.shareLink);
		await showHUD("Stopped recording — copied video URL");
		return;
	}

	if (outcome.status === "stopped") {
		await showHUD("Stopped Cap recording");
		return;
	}

	await showHUD("Requested Cap to stop recording");
}
