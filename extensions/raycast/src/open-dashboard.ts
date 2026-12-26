import { closeMainWindow, open, showHUD } from "@raycast/api";
import { buildDashboardUrl } from "./lib/deeplink";
import { readPreferences } from "./lib/preferences";
import { readCapStore, resolveEffectiveServerUrl } from "./lib/store";

export default async function command(): Promise<void> {
	const preferences = readPreferences();
	const store = readCapStore();
	const serverUrl = resolveEffectiveServerUrl(
		store.general.serverUrl,
		preferences.serverUrl,
	);
	const dashboardUrl = buildDashboardUrl(serverUrl);

	await closeMainWindow();
	await open(dashboardUrl);
	await showHUD("Opened Cap Dashboard");
}
