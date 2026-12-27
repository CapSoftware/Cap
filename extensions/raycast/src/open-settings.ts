import { closeMainWindow, type LaunchProps, open, showHUD } from "@raycast/api";
import { buildOpenSettingsUrl, isSettingsPage } from "./lib/deeplink";
import { ensureCapInstalled } from "./lib/preferences";

interface OpenSettingsArguments {
	page?: string;
}

export default async function command(
	props: LaunchProps<{ arguments: OpenSettingsArguments }>,
): Promise<void> {
	if (!(await ensureCapInstalled())) {
		return;
	}

	const rawPage = props.arguments?.page?.trim();
	const page = rawPage && isSettingsPage(rawPage) ? rawPage : undefined;

	await closeMainWindow();
	await open(buildOpenSettingsUrl(page));
	await showHUD("Requested Cap Settings");
}
