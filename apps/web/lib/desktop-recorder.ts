export const DESKTOP_HANDOFF_KEY = "cap:desktop:last-handoff";
export const DESKTOP_DOWNLOAD_URL = "https://cap.so/download";
export const DESKTOP_OPEN_URL = "cap-desktop://";

const RECENT_DESKTOP_MS = 21 * 24 * 60 * 60 * 1000;
const CHANGE_EVENT = "cap-desktop-preference-change";

export type DesktopStatus = "unavailable" | "unknown" | "preferred";

export function supportsDesktopRecorder() {
	const { userAgent, maxTouchPoints } = navigator;
	return !(
		/Android|iPhone|iPad|iPod|Windows Phone/i.test(userAgent) ||
		(userAgent.includes("Macintosh") && maxTouchPoints > 1)
	);
}

let sessionChoice: number | undefined;

function lastHandoff() {
	if (sessionChoice !== undefined) return sessionChoice;
	try {
		return Number(localStorage.getItem(DESKTOP_HANDOFF_KEY));
	} catch {
		return 0;
	}
}

function remainingTime() {
	const last = lastHandoff();
	const age = Date.now() - last;
	return last > 0 && age >= 0 && age < RECENT_DESKTOP_MS
		? RECENT_DESKTOP_MS - age
		: 0;
}

export function desktopStatus(): DesktopStatus {
	if (!supportsDesktopRecorder()) return "unavailable";
	return remainingTime() ? "preferred" : "unknown";
}

export function setDesktopPreference(enabled: boolean) {
	const time = enabled ? Date.now() : 0;
	try {
		if (enabled) localStorage.setItem(DESKTOP_HANDOFF_KEY, String(time));
		else localStorage.removeItem(DESKTOP_HANDOFF_KEY);
		sessionChoice = undefined;
	} catch {
		sessionChoice = time;
	}
	window.dispatchEvent(new Event(CHANGE_EVENT));
}

export function subscribeDesktopStatus(notify: () => void) {
	if (!supportsDesktopRecorder()) return () => {};
	let timeout: number | undefined;
	const refresh = () => {
		window.clearTimeout(timeout);
		const remaining = remainingTime();
		if (remaining) timeout = window.setTimeout(refresh, remaining);
		notify();
	};
	const onStorage = (event: StorageEvent) => {
		if (event.key === null || event.key === DESKTOP_HANDOFF_KEY) {
			sessionChoice = undefined;
			refresh();
		}
	};
	window.addEventListener("storage", onStorage);
	window.addEventListener("pageshow", refresh);
	window.addEventListener(CHANGE_EVENT, refresh);
	refresh();
	return () => {
		window.clearTimeout(timeout);
		window.removeEventListener("storage", onStorage);
		window.removeEventListener("pageshow", refresh);
		window.removeEventListener(CHANGE_EVENT, refresh);
	};
}
