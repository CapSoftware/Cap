import { useSyncExternalStore } from "react";
import {
	CAP_CHROME_EXTENSION_ICON,
	CAP_CHROME_EXTENSION_INSTALLED_ATTRIBUTE,
	CAP_CHROME_EXTENSION_OPEN_EVENT,
	CAP_CHROME_EXTENSION_PROBE_EVENT,
	CAP_CHROME_EXTENSION_READY_EVENT,
	isGoogleChromeBrowser,
} from "@/lib/chrome-extension";

const initial = { isInstalled: false, isChromeBrowser: false };
const subscribers = new Set<() => void>();
let snapshot = initial;
let cancelCheck: (() => void) | undefined;
let bridge: "legacy" | "probe" | "stale" = "legacy";

function publish(isInstalled: boolean) {
	const isChromeBrowser = isGoogleChromeBrowser();
	if (
		isInstalled === snapshot.isInstalled &&
		isChromeBrowser === snapshot.isChromeBrowser
	)
		return;

	snapshot = { isInstalled, isChromeBrowser };
	for (const update of subscribers) update();
}

function refreshExtension() {
	const live = !window.dispatchEvent(
		new Event(CAP_CHROME_EXTENSION_PROBE_EVENT, { cancelable: true }),
	);
	const marked =
		document.documentElement.getAttribute(
			CAP_CHROME_EXTENSION_INSTALLED_ATTRIBUTE,
		) === "true";

	if (live) bridge = "probe";
	if (bridge === "probe" || !marked) {
		cancelCheck?.();
		publish(live);
		return live;
	}
	if (cancelCheck) return snapshot.isInstalled;

	// Older content scripts leave the marker behind on uninstall. Check their
	// public icon only on marked pages, keeping the current action while it loads.
	publish(bridge !== "stale");
	const icon = new Image();
	const cancel = () => {
		window.clearTimeout(timeout);
		icon.onload = null;
		icon.onerror = null;
		cancelCheck = undefined;
	};
	const finish = (available: boolean) => {
		if (cancelCheck !== cancel) return;
		cancel();
		bridge = available ? "legacy" : "stale";
		publish(available);
	};
	const timeout = window.setTimeout(() => finish(false), 2000);
	cancelCheck = cancel;
	icon.onload = () => finish(true);
	icon.onerror = () => finish(false);
	queueMicrotask(() => {
		if (cancelCheck === cancel)
			icon.src = `${CAP_CHROME_EXTENSION_ICON}?t=${Date.now()}`;
	});
	return snapshot.isInstalled;
}

function onReady() {
	cancelCheck?.();
	bridge = "legacy";
	refreshExtension();
}

function onVisibilityChange() {
	if (document.hidden) cancelCheck?.();
	else refreshExtension();
}

function subscribe(update: () => void) {
	subscribers.add(update);
	if (subscribers.size === 1) {
		window.addEventListener(CAP_CHROME_EXTENSION_READY_EVENT, onReady);
		window.addEventListener("focus", refreshExtension);
		window.addEventListener("pageshow", refreshExtension);
		document.addEventListener("visibilitychange", onVisibilityChange);
		refreshExtension();
	}

	return () => {
		subscribers.delete(update);
		if (subscribers.size > 0) return;
		window.removeEventListener(CAP_CHROME_EXTENSION_READY_EVENT, onReady);
		window.removeEventListener("focus", refreshExtension);
		window.removeEventListener("pageshow", refreshExtension);
		document.removeEventListener("visibilitychange", onVisibilityChange);
		cancelCheck?.();
		snapshot = initial;
		bridge = "legacy";
	};
}

function openRecorder() {
	window.dispatchEvent(new CustomEvent(CAP_CHROME_EXTENSION_OPEN_EVENT));
}

const getSnapshot = () => snapshot;
const getServerSnapshot = () => initial;

export const useCapChromeExtension = () => ({
	...useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot),
	openRecorder,
	refreshExtension,
});
