import {
	isOverlayMessage,
	isRecordingStatusBroadcast,
} from "../shared/messages";
import {
	RECORDING_STATE_KEY,
	SHARED_UI_STATE_KEY,
} from "../shared/storage-keys";
import type { RecordingStatusBroadcast } from "../shared/types";

// The manifest injects only this bootstrap into every page: a few KB of
// vanilla code that decides whether the page actually needs the recorder UI.
// The full overlay/recording-bar bundle (React, icons, ~250KB) is an ES
// module listed in web_accessible_resources and is dynamically imported only
// once recording state or a service-worker message says this tab should show
// something. Plain page loads must stay cheap: reading chrome.storage does
// not wake the MV3 service worker, so the bootstrap never sends runtime
// messages of its own.

type OverlayModule = {
	init: (startupMessages: readonly unknown[]) => Promise<void>;
};

// The phases for which the floating UI (recording bar, camera preview)
// renders. Every other phase needs no UI until a message or a storage change
// says otherwise: "error" reopens the recorder panel through the shared UI
// state's panelOpen flag, which is watched below.
const UI_PHASES = new Set(["creating", "recording", "paused"]);

const BOOTSTRAP_FLAG = "__capExtensionContentBootstrap";
const INSTALLED_ATTRIBUTE = "data-cap-chrome-extension-installed";
const READY_EVENT = "cap-chrome-extension-ready";
const PROBE_EVENT = "cap-chrome-extension-probe";
const OPEN_EVENT = "cap-chrome-extension-open";

const isCapWebOrigin = () => {
	const { hostname, protocol } = window.location;
	if (protocol !== "http:" && protocol !== "https:") return false;

	return (
		hostname === "cap.so" ||
		hostname.endsWith(".cap.so") ||
		hostname === "localhost" ||
		hostname === "127.0.0.1" ||
		hostname === "::1"
	);
};

const readPhase = (value: unknown): string | null => {
	if (!value || typeof value !== "object") return null;
	const status = (value as { status?: unknown }).status;
	if (!status || typeof status !== "object") return null;
	const phase = (status as { phase?: unknown }).phase;
	return typeof phase === "string" ? phase : null;
};

const isUiPhase = (value: unknown) => {
	const phase = readPhase(value);
	return phase !== null && UI_PHASES.has(phase);
};

const readPanelOpen = (value: unknown): boolean =>
	!!value &&
	typeof value === "object" &&
	(value as { panelOpen?: unknown }).panelOpen === true;

const bootstrap = () => {
	const overlayModuleUrl = chrome.runtime.getURL("content/overlay.js");
	// Messages acknowledged while the overlay module is still being fetched.
	// init() hands them to the module, whose components replay them on mount,
	// so the panel toggle or webcam settings push that triggered the lazy
	// load is not dropped.
	const pendingMessages: unknown[] = [];
	let modulePromise: Promise<void> | null = null;
	let moduleStarted = false;
	let sessionRevision = 0;

	const startOverlayModule = () => {
		modulePromise ??= import(/* @vite-ignore */ overlayModuleUrl)
			.then(async (module: OverlayModule) => {
				// React registers listeners after render. Keep queuing messages
				// until then, even on pages where reinjection is forbidden.
				await module.init(pendingMessages);
				moduleStarted = true;
				chrome.runtime.onMessage.removeListener(handleRuntimeMessage);
				chrome.storage.onChanged.removeListener(handleStorageChange);
				document.removeEventListener("visibilitychange", readSharedState);
			})
			.catch(() => {
				// Leave the trigger listeners armed so a later signal retries.
				modulePromise = null;
			});
		return modulePromise;
	};

	const requestSharedOverlay = (message?: RecordingStatusBroadcast) => {
		if (document.visibilityState !== "visible") {
			document.addEventListener("visibilitychange", readSharedState, {
				once: true,
			});
			return;
		}
		if (message) pendingMessages.push(message);
		void startOverlayModule();
	};

	const readSharedState = () => {
		if (modulePromise) return;
		const revision = sessionRevision;
		try {
			chrome.storage.session.get(
				[RECORDING_STATE_KEY, SHARED_UI_STATE_KEY],
				(items) => {
					if (chrome.runtime.lastError || !items || modulePromise) return;
					if (revision !== sessionRevision) {
						readSharedState();
						return;
					}
					if (
						isUiPhase(items[RECORDING_STATE_KEY]) ||
						readPanelOpen(items[SHARED_UI_STATE_KEY])
					) {
						requestSharedOverlay();
					}
				},
			);
		} catch {
			// Session storage access is widened by the service worker on startup;
			// until that has happened there is no recording state to show either.
		}
	};

	const handleStorageChange = (
		changes: Record<string, chrome.storage.StorageChange>,
		areaName: string,
	) => {
		if (areaName !== "session") return;
		if (!changes[RECORDING_STATE_KEY] && !changes[SHARED_UI_STATE_KEY]) return;
		sessionRevision++;
		if (
			isUiPhase(changes[RECORDING_STATE_KEY]?.newValue) ||
			readPanelOpen(changes[SHARED_UI_STATE_KEY]?.newValue)
		) {
			requestSharedOverlay();
		}
	};

	const handleRuntimeMessage = (
		message: unknown,
		_sender: chrome.runtime.MessageSender,
		sendResponse: (response?: unknown) => void,
	) => {
		if (moduleStarted) return false;

		if (isOverlayMessage(message)) {
			// Acknowledge like the full overlay does so the service worker's
			// delivery check (and its inject-and-retry fallback) sees this tab
			// as alive.
			sendResponse({ ok: true });
			if (
				(message.type === "overlay-hide" && !modulePromise) ||
				message.type === "overlay-enter-auto-pip" ||
				message.type === "overlay-exit-auto-pip"
			) {
				// Nothing is mounted, so there is nothing to hide or to move
				// into Picture in Picture; loading the UI just to no-op is waste.
				return false;
			}
			pendingMessages.push(message);
			void startOverlayModule();
			return false;
		}

		if (
			isRecordingStatusBroadcast(message) &&
			UI_PHASES.has(message.status.phase)
		) {
			requestSharedOverlay(message);
		}

		return false;
	};

	chrome.runtime.onMessage.addListener(handleRuntimeMessage);
	chrome.storage.onChanged.addListener(handleStorageChange);

	if (isCapWebOrigin()) {
		window.addEventListener(PROBE_EVENT, (event) => {
			if (chrome.runtime?.id) event.preventDefault();
		});
		window.addEventListener(OPEN_EVENT, () => {
			if (!chrome.runtime?.id) return;
			chrome.runtime.sendMessage(
				{ target: "service-worker", type: "open-recorder-panel" },
				() => {
					void chrome.runtime.lastError;
				},
			);
		});
		document.documentElement.setAttribute(INSTALLED_ATTRIBUTE, "true");
		window.dispatchEvent(new CustomEvent(READY_EVENT));
	}

	readSharedState();
};

// chrome.scripting.executeScript re-runs this file in the same isolated
// world (the service worker injects it before messaging tabs that predate
// the extension), so a second execution must not stack duplicate listeners
// or reload the overlay module.
const globalScope = globalThis as Record<string, unknown>;
if (globalScope[BOOTSTRAP_FLAG] !== true) {
	globalScope[BOOTSTRAP_FLAG] = true;
	bootstrap();
}
