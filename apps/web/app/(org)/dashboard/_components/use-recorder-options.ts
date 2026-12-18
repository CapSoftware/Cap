"use client";

import { useCapChromeExtension } from "hooks/useCapChromeExtension";
import { Chrome, Globe, Monitor } from "lucide-react";
import { useSyncExternalStore } from "react";
import { toast } from "sonner";
import { CAP_CHROME_EXTENSION_URL } from "@/lib/chrome-extension";
import {
	DESKTOP_DOWNLOAD_URL,
	DESKTOP_OPEN_URL,
	desktopStatus,
	setDesktopPreference,
	subscribeDesktopStatus,
} from "@/lib/desktop-recorder";
import { openWebRecorder } from "./web-recorder-host";

const getServerStatus = () => "unavailable" as const;

function openDesktop(preferred: boolean) {
	const download = () => {
		setDesktopPreference(false);
		window.location.assign(DESKTOP_DOWNLOAD_URL);
	};
	window.location.assign(DESKTOP_OPEN_URL);
	if (preferred) {
		toast("Opening Cap Desktop", {
			id: "desktop-recorder",
			action: { label: "Get the app", onClick: download },
		});
	} else {
		toast("Did Cap Desktop open?", {
			id: "desktop-recorder",
			description: "Remember it for this browser.",
			duration: 20000,
			action: { label: "Yes", onClick: () => setDesktopPreference(true) },
			cancel: { label: "Get the app", onClick: download },
		});
	}
}

export function useRecorderOptions() {
	const { isChromeBrowser, isInstalled, openRecorder, refreshExtension } =
		useCapChromeExtension();
	const desktop = useSyncExternalStore(
		subscribeDesktopStatus,
		desktopStatus,
		getServerStatus,
	);
	const browser = {
		id: "browser",
		label: "Record in browser",
		icon: Globe,
		open: openWebRecorder,
	};
	const app = {
		id: "desktop",
		label: "Open Cap Desktop",
		icon: Monitor,
		open: () => openDesktop(desktop === "preferred"),
	};
	const extension = {
		id: "chrome",
		label: "Record with Chrome",
		icon: Chrome,
		open: openRecorder,
	};
	const recorders = [
		...(isInstalled ? [extension] : []),
		...(desktop === "preferred" ? [app] : []),
		browser,
	];
	const installs = [];
	if (desktop !== "unavailable" && !isInstalled && isChromeBrowser) {
		installs.push({
			id: "chrome",
			label: "Add to Chrome",
			href: CAP_CHROME_EXTENSION_URL,
			icon: Chrome,
		});
	}
	if (desktop === "unknown") {
		installs.push({
			id: "desktop",
			label: "Get desktop app",
			href: DESKTOP_DOWNLOAD_URL,
			icon: Monitor,
		});
	}
	return { recorders, installs, app, refreshExtension };
}
