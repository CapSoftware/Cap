import { closeMainWindow, type LaunchProps, open, showHUD } from "@raycast/api";
import {
	buildScreenshotUrl,
	isScreenshotSlot,
	type ScreenshotSlot,
} from "./lib/deeplink";
import { ensureCapInstalled } from "./lib/preferences";

interface TakeScreenshotArguments {
	action?: string;
}

const SLOT_LABELS: Record<ScreenshotSlot, string> = {
	area: "Area screenshot",
	window: "Window screenshot",
	fullscreen: "Fullscreen screenshot",
	previous: "Previous area screenshot",
	"all-in-one": "All-in-One capture",
	scrolling: "Scrolling capture",
	timer: "Self-timer screenshot",
	text: "Text recognition capture",
	history: "Capture history",
	"pin-last": "Pin last screenshot",
};

export default async function command(
	props: LaunchProps<{ arguments: TakeScreenshotArguments }>,
): Promise<void> {
	if (!(await ensureCapInstalled())) {
		return;
	}

	const rawAction = props.arguments?.action?.trim();
	const slot: ScreenshotSlot =
		rawAction && isScreenshotSlot(rawAction) ? rawAction : "area";

	await closeMainWindow();
	await open(buildScreenshotUrl(slot));
	await showHUD(`Cap: ${SLOT_LABELS[slot]}`);
}
