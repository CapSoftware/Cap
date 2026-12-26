import {
	getApplications,
	getPreferenceValues,
	open,
	showToast,
	Toast,
} from "@raycast/api";
import { findCapAppPath } from "./macos";

export interface ExtensionPreferences {
	recordingMode?: string;
	defaultDisplay?: string;
	copyVideoUrlOnStop?: boolean;
	serverUrl?: string;
}

export function readPreferences(): ExtensionPreferences {
	return getPreferenceValues<ExtensionPreferences>();
}

const CAP_BUNDLE_IDS = new Set(["so.cap.desktop", "so.cap.desktop.dev"]);

export async function isCapInstalled(): Promise<boolean> {
	try {
		const apps = await getApplications();
		const match = apps.some(
			(app) =>
				(app.bundleId && CAP_BUNDLE_IDS.has(app.bundleId)) ||
				app.name.toLowerCase() === "cap",
		);
		if (match) {
			return true;
		}
	} catch {
		// Fall back to standard macOS application paths below.
	}
	return findCapAppPath() !== null;
}

export async function ensureCapInstalled(): Promise<boolean> {
	const installed = await isCapInstalled();
	if (installed) {
		return true;
	}
	await showToast({
		style: Toast.Style.Failure,
		title: "Cap Desktop is not installed",
		message: "Install Cap Desktop to control recordings from Raycast.",
		primaryAction: {
			title: "Download Cap",
			onAction: () => {
				void open("https://cap.so/download");
			},
		},
	});
	return false;
}
