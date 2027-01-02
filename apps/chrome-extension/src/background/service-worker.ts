import {
	ApiRequestError,
	createAuthStart,
	fetchBootstrap,
	parseAuthResponse,
	revokeAuth,
} from "../shared/api";
import {
	isRecordingStatusBroadcast,
	isServiceWorkerRequest,
} from "../shared/messages";
import { rememberRecordingMode } from "../shared/preferences";
import {
	isRecorderHostPage,
	RECORDER_OPEN_PARAM,
} from "../shared/recorder-pages";
import {
	clearAuth,
	clearAuthError,
	clearCachedBootstrap,
	clearPendingAuth,
	effectiveApiBaseUrl,
	isOverlayTokenRegistered,
	loadAuth,
	loadAuthError,
	loadCachedBootstrap,
	loadFailedRecordings,
	loadPendingAuth,
	loadSavedServer,
	loadSettings,
	loadSharedRecordingState,
	loadSharedUiState,
	loadStoredAuth,
	loadUploadProgressTab,
	loadWebcamPreviewDismissed,
	registerOverlayToken,
	saveAuth,
	saveAuthError,
	saveCachedBootstrap,
	savePendingAuth,
	saveSettings,
	saveSharedRecordingState,
	saveUploadProgressTab,
	saveWebcamPreviewDismissed,
	serverOrigin,
	type UploadProgressTab,
	updateSharedUiState,
} from "../shared/storage";
import type {
	BootstrapData,
	CameraDevice,
	CameraPreviewErrorReason,
	CameraPreviewEventRelay,
	ExtensionAuth,
	ExtensionSettings,
	MediaPermissionSnapshot,
	MicrophoneDevice,
	MicrophoneWarningVariant,
	OffscreenRequest,
	OffscreenResponse,
	OverlayMessage,
	RecordingCaptureSource,
	RecordingMode,
	RecordingStatus,
	RecordingStatusBroadcast,
	ServiceWorkerRequest,
	ServiceWorkerResponse,
	StartRecordingRequest,
} from "../shared/types";
import { runRecovery } from "./recovery";

// popup.html is web-accessible with use_dynamic_url so sites cannot fingerprint
// the extension via the overlay iframe's static URL; that same flag makes its
// static chrome-extension:// URL fail with ERR_BLOCKED_BY_CLIENT when opened as
// a window. The standalone fallback therefore loads a privileged twin that is
// not in web_accessible_resources.
const POPUP_URL = "popup-window.html";
const OFFSCREEN_URL = "offscreen.html";
const AUTH_TIMEOUT_MS = 10 * 60 * 1000;
const OFFSCREEN_MESSAGE_ATTEMPTS = 3;
const OFFSCREEN_MESSAGE_RETRY_DELAY_MS = 75;
const OVERLAY_MESSAGE_ATTEMPTS = 10;
const OVERLAY_MESSAGE_RETRY_DELAY_MS = 100;

let bootstrapCache: BootstrapData | null = null;
let recordingStatus: RecordingStatus = { phase: "idle" };
let cameraDevicesCache: CameraDevice[] = [];
let microphoneDevicesCache: MicrophoneDevice[] = [];
let mediaPermissionsCache: MediaPermissionSnapshot = {
	camera: "unknown",
	microphone: "unknown",
};
let recoveryVideoId: string | undefined;
let uploadProgressTab: UploadProgressTab | null = null;
let activePreviewTabId: number | null = null;
let pendingPreviewTabId: number | null = null;
let overlaysHiddenForNonCapture = false;
let cameraPreviewsDisconnected = false;
let overlayHideInFlight: Promise<void> | null = null;
let offscreenDocumentCreation: Promise<void> | null = null;
let browserWindowFocused = true;
let externalCaptureAutoPipPending = false;
let recordingStartInFlight: Promise<OffscreenResponse> | null = null;

// Content scripts read the webcam "dismissed" flag and the cached preview
// frame from chrome.storage.session, which is only exposed to trusted
// contexts unless the access level is widened. Without this every session
// storage call from a content script fails.
chrome.storage.session.setAccessLevel({
	accessLevel: "TRUSTED_AND_UNTRUSTED_CONTEXTS",
});

const getActiveTab = () =>
	new Promise<chrome.tabs.Tab | null>((resolve) => {
		chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
			resolve(tabs[0] ?? null);
		});
	});

const getLastFocusedTab = () =>
	new Promise<chrome.tabs.Tab | null>((resolve) => {
		chrome.windows.getLastFocused((focusedWindow) => {
			if (chrome.runtime.lastError || focusedWindow.id === undefined) {
				resolve(null);
				return;
			}
			chrome.tabs.query(
				{ active: true, windowId: focusedWindow.id },
				(tabs) => {
					resolve(tabs[0] ?? null);
				},
			);
		});
	});

const getTabs = () =>
	new Promise<chrome.tabs.Tab[]>((resolve) => {
		chrome.tabs.query({}, resolve);
	});

const getTab = (tabId: number) =>
	new Promise<chrome.tabs.Tab | null>((resolve) => {
		chrome.tabs.get(tabId, (tab) => {
			if (chrome.runtime.lastError) {
				resolve(null);
				return;
			}
			resolve(tab ?? null);
		});
	});

const createTab = (url: string) =>
	new Promise<chrome.tabs.Tab>((resolve, reject) => {
		chrome.tabs.create({ url, active: true }, (tab) => {
			if (chrome.runtime.lastError) {
				reject(
					new Error(chrome.runtime.lastError.message ?? "Failed to open tab"),
				);
				return;
			}
			resolve(tab);
		});
	});

const updateTab = (tabId: number, url: string) =>
	new Promise<chrome.tabs.Tab>((resolve, reject) => {
		chrome.tabs.update(tabId, { url, active: true }, (tab) => {
			if (chrome.runtime.lastError || !tab) {
				reject(
					new Error(
						chrome.runtime.lastError?.message ?? "Failed to update tab",
					),
				);
				return;
			}
			resolve(tab);
		});
	});

const activateTab = (tabId: number) =>
	new Promise<chrome.tabs.Tab | null>((resolve) => {
		chrome.tabs.update(tabId, { active: true }, (tab) => {
			if (chrome.runtime.lastError || !tab) {
				resolve(null);
				return;
			}
			resolve(tab);
		});
	});

const focusWindow = (windowId: number) =>
	new Promise<void>((resolve) => {
		chrome.windows.update(windowId, { focused: true }, () => {
			void chrome.runtime.lastError;
			resolve();
		});
	});

const focusTab = async (tabId: number) => {
	const tab = await getTab(tabId);
	if (tab?.windowId !== undefined) {
		await focusWindow(tab.windowId);
	}
	await activateTab(tabId);
};

const getOffscreenDocumentContexts = async () => {
	const offscreenUrl = chrome.runtime.getURL(OFFSCREEN_URL);
	return new Promise<Array<{ documentUrl?: string }>>((resolve) => {
		chrome.runtime.getContexts(
			{
				contextTypes: [chrome.runtime.ContextType.OFFSCREEN_DOCUMENT],
				documentUrls: [offscreenUrl],
			},
			(contexts) => resolve(contexts),
		);
	});
};

const hasOffscreenDocument = async () =>
	(await getOffscreenDocumentContexts()).length > 0;

const createOffscreenDocument = () =>
	new Promise<void>((resolve, reject) => {
		chrome.offscreen.createDocument(
			{
				url: OFFSCREEN_URL,
				reasons: ["USER_MEDIA", "DISPLAY_MEDIA", "BLOBS", "AUDIO_PLAYBACK"],
				justification: "Record and upload Cap videos from an extension page.",
			},
			() => {
				const error = chrome.runtime.lastError;
				if (!error) {
					resolve();
					return;
				}

				const message = error.message ?? "Failed to create offscreen document";
				if (message.toLowerCase().includes("single offscreen document")) {
					resolve();
					return;
				}

				reject(new Error(message));
			},
		);
	});

const ensureOffscreenDocument = async () => {
	const contexts = await getOffscreenDocumentContexts();
	if (contexts.length > 0) return;

	offscreenDocumentCreation ??= createOffscreenDocument().finally(() => {
		offscreenDocumentCreation = null;
	});
	await offscreenDocumentCreation;
};

const closeOffscreenDocument = () =>
	new Promise<void>((resolve) => {
		chrome.offscreen.closeDocument(() => {
			void chrome.runtime.lastError;
			resolve();
		});
	});

const wait = (durationMs: number) =>
	new Promise<void>((resolve) => {
		globalThis.setTimeout(resolve, durationMs);
	});

// A runtime message reaches every extension page. When the offscreen document
// is still loading, the panel or welcome page can receive it first and let it
// go unanswered, so a closed port means the same as a missing receiver: the
// offscreen listener never kept the channel open.
const isTransientOffscreenMessageError = (error: unknown) => {
	if (!(error instanceof Error)) return false;
	const message = error.message.toLowerCase();
	return (
		message.includes("receiving end does not exist") ||
		message.includes("could not establish connection") ||
		message.includes("message port closed before a response was received")
	);
};

const sendOffscreenRuntimeMessage = (message: OffscreenRequest) =>
	new Promise<OffscreenResponse>((resolve, reject) => {
		chrome.runtime.sendMessage(message, (response) => {
			if (chrome.runtime.lastError) {
				reject(new Error(chrome.runtime.lastError.message ?? "Message failed"));
				return;
			}
			resolve(response as OffscreenResponse);
		});
	});

const sendOffscreen = async (
	message: OffscreenRequest,
	options: { createIfMissing?: boolean; shouldRetry?: () => boolean } = {},
) => {
	if (options.createIfMissing === false) {
		const hasDocument = await hasOffscreenDocument();
		if (!hasDocument) {
			return { ok: true, status: recordingStatus } satisfies OffscreenResponse;
		}
	} else {
		await ensureOffscreenDocument();
	}

	let lastError: unknown;
	for (let attempt = 1; attempt <= OFFSCREEN_MESSAGE_ATTEMPTS; attempt += 1) {
		try {
			return await sendOffscreenRuntimeMessage(message);
		} catch (error) {
			lastError = error;
			if (
				options.createIfMissing === false ||
				attempt === OFFSCREEN_MESSAGE_ATTEMPTS ||
				!isTransientOffscreenMessageError(error) ||
				options.shouldRetry?.() === false
			) {
				break;
			}
			await wait(OFFSCREEN_MESSAGE_RETRY_DELAY_MS);
			await ensureOffscreenDocument();
		}
	}

	throw lastError instanceof Error ? lastError : new Error(String(lastError));
};

const getTabStreamId = (tabId: number) =>
	new Promise<string>((resolve, reject) => {
		chrome.tabCapture.getMediaStreamId({ targetTabId: tabId }, (streamId) => {
			if (chrome.runtime.lastError) {
				reject(
					new Error(
						chrome.runtime.lastError.message ?? "Failed to capture tab",
					),
				);
				return;
			}
			resolve(streamId);
		});
	});

const sendOverlayMessage = (tabId: number, message: OverlayMessage) =>
	new Promise<boolean>((resolve) => {
		chrome.tabs.sendMessage(tabId, message, () => {
			resolve(!chrome.runtime.lastError);
		});
	});

const sendOverlayMessageWithRetries = async (
	tabId: number,
	message: OverlayMessage,
) => {
	for (let attempt = 1; attempt <= OVERLAY_MESSAGE_ATTEMPTS; attempt += 1) {
		if (await sendOverlayMessage(tabId, message)) return true;
		if (attempt < OVERLAY_MESSAGE_ATTEMPTS) {
			await wait(OVERLAY_MESSAGE_RETRY_DELAY_MS);
		}
	}

	return false;
};

const sendOverlay = async (
	tabId: number,
	message: OverlayMessage,
	injectIfMissing = true,
) => {
	const delivered = await sendOverlayMessage(tabId, message);
	if (delivered) return true;
	if (!injectIfMissing) return false;
	if (isRecorderHostPage((await getTab(tabId))?.url)) {
		return sendOverlayMessageWithRetries(tabId, message);
	}

	const injected = await new Promise<boolean>((resolve) => {
		chrome.scripting.executeScript(
			{ target: { tabId }, files: ["assets/content-bootstrap.js"] },
			() => resolve(!chrome.runtime.lastError),
		);
	});

	if (!injected) return false;

	return sendOverlayMessageWithRetries(tabId, message);
};

const canInjectIntoTab = (tab: chrome.tabs.Tab) => {
	if (tab.id === undefined) return false;
	if (!tab.url) return true;
	if (isRecorderHostPage(tab.url)) return true;
	try {
		const protocol = new URL(tab.url).protocol;
		return (
			protocol === "http:" || protocol === "https:" || protocol === "file:"
		);
	} catch {
		return false;
	}
};

const isWebPageSender = (sender: chrome.runtime.MessageSender) => {
	if (!sender.tab) return false;
	const senderUrl = sender.url ?? "";
	return !senderUrl.startsWith("chrome-extension:");
};

// Cap's own pages run the overlay as the top-level document of a tab. When
// embedded in a frame they could be a hostile site's iframe, so only the top
// frame counts.
const isRecorderHostSender = (sender: chrome.runtime.MessageSender) =>
	Boolean(sender.tab) && sender.frameId === 0 && isRecorderHostPage(sender.url);

// camera-preview.html is web accessible, so any site can load it in an
// iframe. Only honour camera requests carrying a token that one of our
// content scripts registered: web pages cannot send runtime messages, so a
// registered token proves the frame was embedded by the extension overlay.
const isCameraPreviewRequestAllowed = async (
	sender: chrome.runtime.MessageSender,
	sessionId: string,
) => {
	const token = sessionId.split(":")[0] ?? "";
	if (!(await isOverlayTokenRegistered(token))) return false;

	const senderUrl = sender.url ?? "";
	if (senderUrl.startsWith("chrome-extension:")) {
		// The camera preview document is the only extension page that drives
		// the camera.
		try {
			return new URL(senderUrl).pathname === "/camera-preview.html";
		} catch {
			return false;
		}
	}

	// Otherwise the sender is a content script (the parent PiP fallback).
	return Boolean(sender.tab);
};

// Preview events (webcam frames, drag, errors) may only originate from the
// camera-preview document itself, and only one whose URL-hash token a content
// script registered. They are then relayed to the embedding tab's content
// script over chrome.tabs.sendMessage — never window.postMessage, which the
// recorded page could listen to.
const isCameraPreviewEventAllowed = async (
	sender: chrome.runtime.MessageSender,
	token: string,
) => {
	if (!token || !(await isOverlayTokenRegistered(token))) return false;
	const senderUrl = sender.url ?? "";
	if (!senderUrl.startsWith("chrome-extension:")) return false;
	try {
		return new URL(senderUrl).pathname === "/camera-preview.html";
	} catch {
		return false;
	}
};

const isActiveRecordingStatus = (status: RecordingStatus) =>
	status.phase === "recording" ||
	status.phase === "paused" ||
	status.phase === "uploading";

const isCapturingRecordingStatus = (status: RecordingStatus) =>
	status.phase === "recording" || status.phase === "paused";

const isRecordingPreviewStatus = (status: RecordingStatus) =>
	status.phase === "creating" ||
	status.phase === "recording" ||
	status.phase === "paused";

const normalizeComparableText = (value: string) =>
	value.toLowerCase().replace(/\s+/g, " ").trim();

const getComparableCaptureLabel = (label: string) =>
	normalizeComparableText(label)
		.replace(
			/^(chrome tab|browser tab|tab|window|application|screen|display)\s*[:|-]\s*/,
			"",
		)
		.replace(
			/\s+-\s+(google chrome|chrome|chromium|microsoft edge|edge|brave|arc|opera|vivaldi).*$/,
			"",
		)
		.trim();

const getCapturedTabScore = (tab: chrome.tabs.Tab, label: string) => {
	if (!tab.title) return 0;
	const rawLabel = normalizeComparableText(label);
	const comparableLabel = getComparableCaptureLabel(label);
	const title = normalizeComparableText(tab.title);
	if (!title || !comparableLabel) return 0;
	if (title === comparableLabel || title === rawLabel) return 1000;
	if (rawLabel.includes(title)) return 900 + title.length;
	if (comparableLabel.includes(title)) return 800 + title.length;
	if (title.includes(comparableLabel) && comparableLabel.length >= 8) {
		return 700 + comparableLabel.length;
	}
	return 0;
};

const findCapturedBrowserTabId = async (source: RecordingCaptureSource) => {
	if (source.tabId !== undefined) return source.tabId;
	if (!source.label) return null;
	const tabs = await getTabs();
	let bestTabId: number | null = null;
	let bestScore = 0;
	for (const tab of tabs) {
		if (tab.id === undefined) continue;
		const score = getCapturedTabScore(tab, source.label);
		if (score > bestScore) {
			bestScore = score;
			bestTabId = tab.id;
		}
	}
	return bestScore > 0 ? bestTabId : null;
};

const isBrowserCaptureSource = (source: RecordingCaptureSource) =>
	source.detectedMode === "tab" ||
	source.displaySurface === "browser" ||
	source.displaySurface === "tab";

const isWindowCaptureSource = (source: RecordingCaptureSource) =>
	source.detectedMode === "window" ||
	source.displaySurface === "window" ||
	source.displaySurface === "application";

const isLikelyBrowserWindow = (source: RecordingCaptureSource) => {
	if (!source.label) return false;
	return /\b(google chrome|chrome|chromium|microsoft edge|edge|brave|arc|opera|vivaldi)\b/i.test(
		source.label,
	);
};

const shouldAutoPipCaptureSource = (source: RecordingCaptureSource) =>
	isWindowCaptureSource(source) && !isLikelyBrowserWindow(source);

const isWebcamPreviewEnabled = (settings: ExtensionSettings) =>
	Boolean(settings.webcam.enabled);

const shouldShowWebcamPreview = async (
	settings: ExtensionSettings,
	recording: boolean,
	recorderOpen = false,
) => {
	if (!isWebcamPreviewEnabled(settings)) return false;
	const dismissed = await loadWebcamPreviewDismissed();
	if (dismissed) return false;
	if (recording || recorderOpen) return true;
	return (await loadSharedUiState()).panelOpen;
};

const setActionPopup = (popup: string) =>
	new Promise<void>((resolve) => {
		chrome.action.setPopup({ popup }, () => resolve());
	});

const setActionBadgeText = (text: string) =>
	new Promise<void>((resolve) => {
		chrome.action.setBadgeText({ text }, () => resolve());
	});

const setActionTitle = (title: string) =>
	new Promise<void>((resolve) => {
		chrome.action.setTitle({ title }, () => resolve());
	});

const updateActionForStatus = (nextStatus: RecordingStatus) => {
	const isCapturing = isCapturingRecordingStatus(nextStatus);
	return Promise.all([
		// The recorder renders inside the page, so the action never opens a popup.
		setActionPopup(""),
		setActionBadgeText(isCapturing ? "REC" : ""),
		setActionTitle(
			isCapturing ? "Stop Cap recording" : "Record your screen with Cap",
		),
	]).then(() => undefined);
};

let lastSharedRecordingStateJson: string | null = null;

const setRecordingStatus = (nextStatus: RecordingStatus) => {
	recordingStatus = nextStatus;
	if (isRecordingPreviewStatus(nextStatus)) {
		overlaysHiddenForNonCapture = false;
		cameraPreviewsDisconnected = false;
	}
	void updateActionForStatus(nextStatus);
	// Session storage is the cross-tab source of truth: every tab's floating
	// bar subscribes to this key, so switching tabs never shows stale state.
	// Skip identical writes — each write fans a storage.onChanged event out to
	// every open tab, and status polls would otherwise rewrite an unchanged
	// status several times per second.
	const sharedState = {
		status: nextStatus,
		plan: bootstrapCache?.plan ?? null,
	};
	const sharedStateJson = JSON.stringify(sharedState);
	if (sharedStateJson === lastSharedRecordingStateJson) return;
	lastSharedRecordingStateJson = sharedStateJson;
	void saveSharedRecordingState({
		...sharedState,
		updatedAt: Date.now(),
	}).catch(() => undefined);
};

const syncPanelForStatus = (status: RecordingStatus) => {
	if (status.phase === "error") {
		// Reopen the panel everywhere so the failure is actually visible; only
		// the tab on screen renders it.
		void updateSharedUiState((current) => ({
			...current,
			panelOpen: true,
			readyBarDismissed: false,
			updatedAt: Date.now(),
		})).catch(() => undefined);
		return;
	}
	if (status.phase !== "idle") {
		void updateSharedUiState((current) =>
			current.panelOpen
				? { ...current, panelOpen: false, updatedAt: Date.now() }
				: current,
		).catch(() => undefined);
	}
};

const hidePreviewTab = async (tabId: number) => {
	await sendOverlay(tabId, { type: "overlay-hide" }, false).catch(
		() => undefined,
	);
	if (activePreviewTabId === tabId) {
		activePreviewTabId = null;
	}
	if (pendingPreviewTabId === tabId) {
		pendingPreviewTabId = null;
	}
};

const hidePreviewTabsExcept = async (activeTabId: number) => {
	const tabs = await getTabs();
	await Promise.all(
		tabs.map((tab) => {
			if (
				tab.id === undefined ||
				tab.id === activeTabId ||
				!canInjectIntoTab(tab)
			) {
				return undefined;
			}
			return sendOverlay(tab.id, { type: "overlay-hide" }, false).catch(
				() => undefined,
			);
		}),
	);
};

const showOverlayInActiveTab = async (
	settings: ExtensionSettings,
	recording: boolean,
	recorderOpen = false,
) => {
	if (!(await shouldShowWebcamPreview(settings, recording, recorderOpen))) {
		await broadcastOverlayHide();
		return false;
	}

	const tab = await getActiveTab();
	return showOverlayInTab(tab, settings, recording, recorderOpen);
};

const showOverlayInTab = async (
	tab: chrome.tabs.Tab | null,
	settings: ExtensionSettings,
	recording: boolean,
	recorderOpen = false,
) => {
	if (!(await shouldShowWebcamPreview(settings, recording, recorderOpen))) {
		await broadcastOverlayHide();
		return false;
	}

	return sendWebcamPreview(tab, settings, recording);
};

const sendWebcamPreview = async (
	tab: chrome.tabs.Tab | null,
	settings: ExtensionSettings,
	recording: boolean,
) => {
	if (!tab || !canInjectIntoTab(tab) || tab.id === undefined) return false;
	const delivered = await sendOverlay(tab.id, {
		type: "overlay-settings",
		settings: settings.webcam,
		recording,
	});
	if (!delivered) return false;

	if (activePreviewTabId === null || activePreviewTabId === tab.id) {
		activePreviewTabId = tab.id;
		pendingPreviewTabId = null;
		await hidePreviewTabsExcept(tab.id);
	} else {
		pendingPreviewTabId = tab.id;
	}

	return true;
};

const closeAllExtensionUi = async () => {
	recoveryVideoId = undefined;
	const currentStatus = await syncRecordingStatus().catch(
		() => recordingStatus,
	);
	// The panel dismisses itself after a successful start; that dismissal must
	// not tear down the camera or recording bar that now belong to the capture.
	if (isRecordingPreviewStatus(currentStatus)) {
		await updateSharedUiState((current) => ({
			...current,
			panelOpen: false,
			updatedAt: Date.now(),
		}));
		return;
	}
	await saveWebcamPreviewDismissed(true);
	// Closing the recorder acknowledges a surfaced failure; otherwise the
	// error keeps reappearing every time the panel opens.
	if (recordingStatus.phase === "error") {
		setRecordingStatus({ phase: "idle" });
		await sendOffscreen(
			{ target: "offscreen", type: "acknowledge-error" },
			{ createIfMissing: false },
		).catch(() => undefined);
	}
	await Promise.all([
		broadcastOverlayHide(),
		updateSharedUiState((current) => ({
			...current,
			panelOpen: false,
			updatedAt: Date.now(),
		})).then(() => undefined),
	]);
};

const showPreviewForRecorderOpen = async (
	tab: chrome.tabs.Tab,
	status: RecordingStatus,
) => {
	const [settings, auth] = await Promise.all([loadSettings(), loadAuth()]);
	if (!auth || !isWebcamPreviewEnabled(settings)) return;
	await allowWebcamPreview();
	await showOverlayInTab(tab, settings, isRecordingPreviewStatus(status), true);
};

type InjectableTab = chrome.tabs.Tab & { id: number };

const getRecorderPanelTabs = async (actionTab?: chrome.tabs.Tab) => {
	const candidates = [
		actionTab ?? null,
		await getActiveTab(),
		await getLastFocusedTab(),
	];
	const seen = new Set<number>();

	return candidates.filter((tab): tab is InjectableTab => {
		if (!tab || tab.id === undefined || !canInjectIntoTab(tab)) return false;
		if (seen.has(tab.id)) return false;
		seen.add(tab.id);
		return true;
	});
};

const openRecorderPanel = async (actionTab?: chrome.tabs.Tab) => {
	// Clicking the action toggles the recorder UI. When it is already open,
	// close it through the same path as the panel's own close button so the
	// camera preview is torn down too — a blind panel-toggle would hide the
	// panel and recording bar but leave the camera window stranded.
	const sharedUi = await loadSharedUiState().catch(() => null);
	if (sharedUi?.panelOpen) {
		await closeAllExtensionUi();
		return;
	}

	const currentStatus = await syncRecordingStatus().catch(
		() => recordingStatus,
	);
	for (const tab of await getRecorderPanelTabs(actionTab)) {
		const delivered = await sendOverlay(tab.id, {
			type: "overlay-panel-toggle",
		});
		if (delivered) {
			await focusTab(tab.id);
			void showPreviewForRecorderOpen(tab, currentStatus).catch(
				() => undefined,
			);
			return;
		}
	}

	// Browser pages (New Tab, settings, the Web Store) cannot show the
	// in-page recorder, so it opens on a Cap page instead.
	const opened = await openRecorderOnCapPage(
		actionTab ?? (await getActiveTab()),
	).catch(() => false);
	if (opened) return;

	chrome.windows.create({
		url: chrome.runtime.getURL(POPUP_URL),
		type: "popup",
		width: 332,
		height: 600,
	});
};

// The action click grants activeTab, which exposes the clicked tab's URL
// even for browser pages.
const NEW_TAB_URL =
	/^(chrome|edge|brave|vivaldi|opera):\/\/(newtab|new-tab-page)\/?$|^about:blank$/;

// An empty New Tab is replaced by the Cap page; any other page keeps its tab
// and gets the Cap page beside it. The page asks for the panel once loaded.
const openRecorderOnCapPage = async (fromTab: chrome.tabs.Tab | null) => {
	const url = new URL(chrome.runtime.getURL("how-it-works.html"));
	url.searchParams.set(RECORDER_OPEN_PARAM, "open");
	const fromUrl = fromTab?.url ?? fromTab?.pendingUrl ?? "";
	if (fromTab?.id !== undefined && NEW_TAB_URL.test(fromUrl)) {
		await updateTab(fromTab.id, url.toString());
		return true;
	}
	const tab = await new Promise<chrome.tabs.Tab>((resolve, reject) => {
		chrome.tabs.create(
			{
				url: url.toString(),
				active: true,
				...(fromTab
					? {
							windowId: fromTab.windowId,
							index: fromTab.index + 1,
							openerTabId: fromTab.id,
						}
					: {}),
			},
			(created) => {
				if (chrome.runtime.lastError || !created) {
					reject(new Error(chrome.runtime.lastError?.message));
					return;
				}
				resolve(created);
			},
		);
	});
	if (tab.windowId !== undefined) await focusWindow(tab.windowId);
	return true;
};

const showRecorderPanelInTab = async (tab: chrome.tabs.Tab) => {
	const currentStatus = await syncRecordingStatus().catch(
		() => recordingStatus,
	);
	await updateSharedUiState((current) => ({
		...current,
		panelOpen: true,
		readyBarDismissed: false,
		updatedAt: Date.now(),
	}));
	await showPreviewForRecorderOpen(tab, currentStatus).catch(() => undefined);
};

const getPreviewTabIdForPip = async () => {
	const settings = await loadSettings();
	if (
		!(await shouldShowWebcamPreview(
			settings,
			isRecordingPreviewStatus(recordingStatus),
		))
	) {
		return null;
	}
	if (activePreviewTabId !== null) return activePreviewTabId;
	const tab = await getLastFocusedTab();
	if (!tab || !canInjectIntoTab(tab) || tab.id === undefined) return null;
	activePreviewTabId = tab.id;
	return tab.id;
};

const enterActivePreviewAutoPip = async () => {
	const tabId = await getPreviewTabIdForPip();
	if (tabId === null) return false;
	return sendOverlay(tabId, { type: "overlay-enter-auto-pip" }, false).catch(
		() => false,
	);
};

const exitActivePreviewAutoPip = async () => {
	const tabId = await getPreviewTabIdForPip();
	if (tabId === null) return false;
	return sendOverlay(tabId, { type: "overlay-exit-auto-pip" }, false).catch(
		() => false,
	);
};

const disconnectAllCameraPreviews = async () => {
	const response = await sendOffscreen(
		{ target: "offscreen", type: "disconnect-camera-previews" },
		{ createIfMissing: false },
	);
	return response.ok;
};

const broadcastOverlayHide = async () => {
	activePreviewTabId = null;
	pendingPreviewTabId = null;
	const disconnected = await disconnectAllCameraPreviews().catch(() => false);
	const tabs = await getTabs();
	await Promise.all(
		tabs.map((tab) => {
			if (!canInjectIntoTab(tab) || tab.id === undefined) {
				return undefined;
			}
			return sendOverlay(tab.id, { type: "overlay-hide" }, false).catch(
				() => undefined,
			);
		}),
	);
	return disconnected;
};

// A preview that is still opening has no tab yet, so allowing one also means
// the next status update after capture has to hide overlays again.
const allowWebcamPreview = async () => {
	overlaysHiddenForNonCapture = false;
	await saveWebcamPreviewDismissed(false);
};

const hasActivePreviewTab = () =>
	activePreviewTabId !== null || pendingPreviewTabId !== null;

const needsNonCaptureOverlayHide = () =>
	!overlaysHiddenForNonCapture ||
	!cameraPreviewsDisconnected ||
	hasActivePreviewTab();

const ensureNonCaptureOverlaysHidden = async () => {
	while (true) {
		if (overlayHideInFlight) {
			// A run that failed leaves the work to whoever waited for it.
			await overlayHideInFlight.catch(() => undefined);
			if (isRecordingPreviewStatus(recordingStatus)) return;
			continue;
		}
		if (!needsNonCaptureOverlayHide()) return;

		const shouldBroadcastTabs =
			!overlaysHiddenForNonCapture || hasActivePreviewTab();
		const hideRun = (async () => {
			// Marked first, so a preview that is allowed or connects while this
			// runs clears its mark again.
			cameraPreviewsDisconnected = true;
			if (shouldBroadcastTabs) {
				overlaysHiddenForNonCapture = true;
				try {
					await saveWebcamPreviewDismissed(true);
					if (!(await broadcastOverlayHide())) {
						cameraPreviewsDisconnected = false;
					}
				} catch (error) {
					overlaysHiddenForNonCapture = false;
					cameraPreviewsDisconnected = false;
					throw error;
				}
				if (hasActivePreviewTab()) overlaysHiddenForNonCapture = false;
				return;
			}
			const disconnected = await disconnectAllCameraPreviews().catch(
				() => false,
			);
			if (!disconnected) cameraPreviewsDisconnected = false;
		})();
		overlayHideInFlight = hideRun;
		try {
			await hideRun;
		} finally {
			if (overlayHideInFlight === hideRun) {
				overlayHideInFlight = null;
			}
		}
		if (isRecordingPreviewStatus(recordingStatus) || !hasActivePreviewTab()) {
			return;
		}
	}
};

const broadcastOverlayCountdown = async (
	seconds: number,
	durationMs: number,
	endsAt: number,
	recordedTabId?: number,
) => {
	const tabs = await getTabs();
	await Promise.all(
		tabs.map((tab) => {
			if (!canInjectIntoTab(tab) || tab.id === undefined) {
				return undefined;
			}
			if (!tab.active && tab.id !== recordedTabId) return undefined;
			// The recorded tab may still be lazy-loading its overlay when the
			// countdown starts, so it gets the injecting, retrying send that keeps
			// the count visible there.
			return sendOverlay(
				tab.id,
				{
					type: "overlay-countdown",
					seconds,
					durationMs,
					endsAt,
				},
				tab.id === recordedTabId,
			).catch(() => undefined);
		}),
	);
};

const broadcastRecordingStatusToTabs = async (status: RecordingStatus) => {
	const message: RecordingStatusBroadcast = {
		target: "recording-status",
		type: "recording-status-changed",
		status,
	};
	const tabs = await getTabs();
	await Promise.all(
		tabs.map((tab) => {
			if (!canInjectIntoTab(tab) || tab.id === undefined) {
				return undefined;
			}
			const tabId = tab.id;
			return new Promise<void>((resolve) => {
				chrome.tabs.sendMessage(tabId, message, () => {
					void chrome.runtime.lastError;
					resolve();
				});
			});
		}),
	);
};

const setRecordingStatusAndBroadcast = (nextStatus: RecordingStatus) => {
	// Progress ticks arrive from the offscreen recorder every 500ms; fanning
	// each one out with a tabs.query plus a per-tab sendMessage multiplies a
	// sustained 2/sec storm by the tab count. The session-storage mirror
	// written by setRecordingStatus (deduped against identical states) is the
	// per-tick fan-out; per-tab messages are reserved for phase transitions,
	// which consumers use as low-frequency "something changed" wake-ups.
	const phaseChanged = nextStatus.phase !== recordingStatus.phase;
	setRecordingStatus(nextStatus);
	if (phaseChanged) {
		void broadcastRecordingStatusToTabs(nextStatus);
	}
	syncPanelForStatus(nextStatus);
};

const injectOverlayIntoOpenTabs = async () => {
	const tabs = await getTabs();
	await Promise.all(
		tabs.map((tab) => {
			if (!canInjectIntoTab(tab) || tab.id === undefined) {
				return undefined;
			}
			const tabId = tab.id;
			return new Promise<void>((resolve) => {
				chrome.scripting.executeScript(
					{ target: { tabId }, files: ["assets/content-bootstrap.js"] },
					() => {
						void chrome.runtime.lastError;
						resolve();
					},
				);
			});
		}),
	);
};

const broadcastCameraDevices = (devices: CameraDevice[]) => {
	chrome.runtime.sendMessage(
		{
			type: "camera-devices-changed",
			devices,
		},
		() => undefined,
	);
};

// The recorder panel is a cross-origin iframe, so its own enumerateDevices()
// returns no labelled devices even when the grant exists, and its permission
// query is delegated from the host page. Enumerate and query permissions in
// the offscreen document instead (a top-level extension page that keeps the
// grant) and cache the result. Empty results never overwrite a populated
// cache: a transient enumeration that loses labels must not wipe known
// devices.
const refreshMediaDevicesFromOffscreen = async () => {
	try {
		const response = await sendOffscreen({
			target: "offscreen",
			type: "enumerate-devices",
		});
		if (!response.ok) return;
		if (response.permissions) {
			mediaPermissionsCache = response.permissions;
			// A grant Chrome has reset (its automatic clean-up of unused
			// permissions, or a manual revoke) must drop the cached device list,
			// otherwise the stale entries hide that recording can no longer reach
			// any camera/mic. Empty enumeration results alone never clear the
			// cache — a cross-origin context that transiently loses labels would
			// then wipe known devices — so only a definitively non-granted state
			// triggers the clear.
			if (
				response.permissions.camera === "prompt" ||
				response.permissions.camera === "denied"
			) {
				if (cameraDevicesCache.length > 0) {
					cameraDevicesCache = [];
					broadcastCameraDevices(cameraDevicesCache);
				}
			}
			if (
				response.permissions.microphone === "prompt" ||
				response.permissions.microphone === "denied"
			) {
				microphoneDevicesCache = [];
			}
		}
		if (response.devices) {
			if (response.devices.cameras.length > 0) {
				cameraDevicesCache = response.devices.cameras;
				broadcastCameraDevices(cameraDevicesCache);
			}
			if (response.devices.microphones.length > 0) {
				microphoneDevicesCache = response.devices.microphones;
			}
		}
	} catch {
		// Fall back to whatever is already cached.
	}
};

const getUploadProgressUrl = (videoId: string) => {
	const url = new URL(chrome.runtime.getURL("uploading.html"));
	url.searchParams.set("videoId", videoId);
	return url.toString();
};

// Keep the video id even after the tab closes. A delayed save must not
// reopen a tab the user closed or navigated away from, even across worker restarts.
const setUploadProgressTab = (tab: UploadProgressTab | null) => {
	uploadProgressTab = tab;
	void saveUploadProgressTab(tab).catch(() => undefined);
};

const getUploadProgressTab = async () =>
	uploadProgressTab ?? (await loadUploadProgressTab().catch(() => null));

const getUploadProgressTabId = async (videoId: string) => {
	const progress = await getUploadProgressTab();
	if (progress?.videoId !== videoId) return null;
	const tab = await getTab(progress.tabId).catch(() => null);
	if ((tab?.pendingUrl || tab?.url) !== getUploadProgressUrl(videoId))
		return null;
	return progress.tabId;
};

const openRecordingDestinationInner = async (status: RecordingStatus) => {
	if (status.phase === "completed") {
		await createTab(status.shareUrl);
		return;
	}

	if (
		(status.phase !== "uploading" && status.phase !== "error") ||
		!status.videoId
	)
		return;
	if ((await getUploadProgressTab())?.videoId === status.videoId) return;
	if (status.phase === "error" && status.videoId !== recoveryVideoId) return;
	const url = getUploadProgressUrl(status.videoId);
	const tab = await createTab(url);
	if (tab.id !== undefined)
		setUploadProgressTab({ tabId: tab.id, videoId: status.videoId });
};

// Serialised: concurrent callers (the free-plan auto-stop tick re-sends
// stop-recording until finalize starts) could otherwise both read a null
// upload-tab id before either persists one and open duplicate tabs.
let openRecordingDestinationQueue: Promise<void> = Promise.resolve();

const openRecordingDestination = (status: RecordingStatus) => {
	const run = openRecordingDestinationQueue.then(() =>
		openRecordingDestinationInner(status),
	);
	openRecordingDestinationQueue = run.then(
		() => undefined,
		() => undefined,
	);
	return run;
};

let bootstrapGeneration = 0;
let bootstrapRefreshInFlight: Promise<BootstrapData> | null = null;
let bootstrapCacheReset: Promise<void> = Promise.resolve();

const resetBootstrapCache = () => {
	bootstrapGeneration++;
	bootstrapCache = null;
	bootstrapRefreshInFlight = null;
	bootstrapCacheReset = clearCachedBootstrap();
	return bootstrapCacheReset;
};

const requireBootstrapGeneration = (generation: number) => {
	if (generation !== bootstrapGeneration) {
		throw new Error("Sign-in changed. Please try again.");
	}
};

let retryInFlight = false;
let authWrites: Promise<unknown> = Promise.resolve();
const queueAuthWrite = <T>(write: () => Promise<T>) => {
	const run = authWrites.then(write);
	authWrites = run.catch(() => undefined);
	return run;
};

const bindStoredAuth = async () => {
	const auth = await loadStoredAuth();
	if (!auth) return null;
	const source = auth.apiBaseUrl ?? (await loadSavedServer());
	if (auth.apiBaseUrl === undefined && source !== effectiveApiBaseUrl(source)) {
		await clearAuth();
		await resetBootstrapCache();
		await clearAuthError();
		return null;
	}
	let apiBaseUrl: string;
	try {
		apiBaseUrl = serverOrigin(source);
	} catch {
		await clearAuth();
		await resetBootstrapCache();
		return null;
	}
	const bound = { ...auth, apiBaseUrl };
	if (auth.apiBaseUrl !== undefined) return bound;
	await saveAuth(bound);
	return bound;
};

const savePreferences = (settings: ExtensionSettings) =>
	queueAuthWrite(async () => {
		const next = { ...settings, apiBaseUrl: await loadSavedServer() };
		await saveSettings(next);
		return next;
	});

const signOutOfOtherServer = async (
	settings: ExtensionSettings,
	auth: Awaited<ReturnType<typeof bindStoredAuth>>,
) => {
	if (!auth || auth.apiBaseUrl === serverOrigin(settings.apiBaseUrl)) return;
	let warning: string | undefined;
	try {
		await revokeAuth(auth, 5000);
	} catch (error) {
		if (!(error instanceof ApiRequestError && error.status === 401))
			warning = `Saved. We couldn't sign you out of ${new URL(auth.apiBaseUrl).host}. If it's still running, sign out there too.`;
	}
	await saveAuthError(
		`Signed out because the Cap URL changed. Sign in to ${new URL(settings.apiBaseUrl).host} to keep recording.`,
	);
	await clearAuth();
	await resetBootstrapCache();
	await clearPendingAuth();
	return warning;
};

const reconcileServer = () =>
	queueAuthWrite(async () =>
		signOutOfOtherServer(await loadSettings(), await bindStoredAuth()),
	);

const refreshBootstrap = (settings: ExtensionSettings, auth: ExtensionAuth) => {
	if (bootstrapRefreshInFlight) return bootstrapRefreshInFlight;
	const generation = bootstrapGeneration;
	const refresh = fetchBootstrap(settings, auth)
		.then(async (bootstrap) => {
			requireBootstrapGeneration(generation);
			bootstrapCache = bootstrap;
			await saveCachedBootstrap(bootstrap);
			requireBootstrapGeneration(generation);
			return bootstrap;
		})
		.finally(() => {
			if (bootstrapRefreshInFlight === refresh) {
				bootstrapRefreshInFlight = null;
			}
		});
	bootstrapRefreshInFlight = refresh;
	return refresh;
};

const loadBootstrapCache = async (auth: ExtensionAuth) => {
	const generation = bootstrapGeneration;
	await bootstrapCacheReset;
	const cached = bootstrapCache ?? (await loadCachedBootstrap());
	requireBootstrapGeneration(generation);
	bootstrapCache = cached?.user.id === auth.userId ? cached : null;
	return bootstrapCache;
};

const START_PLAN_REFRESH_TIMEOUT_MS = 3000;

// The recorder enforces the free-plan limit from the bootstrap it is started
// with, and a cached free plan can predate an upgrade, so a free-plan start
// re-checks the plan. A slow or failed request falls back to the cache.
const refreshFreePlanForStart = async (
	settings: ExtensionSettings,
	auth: ExtensionAuth,
	cached: BootstrapData,
) => {
	if (cached.plan.isPro) return cached;
	let timer: ReturnType<typeof setTimeout> | undefined;
	try {
		const fresh = await Promise.race([
			refreshBootstrap(settings, auth),
			new Promise<null>((resolve) => {
				timer = setTimeout(() => resolve(null), START_PLAN_REFRESH_TIMEOUT_MS);
			}),
		]);
		return fresh ?? cached;
	} catch {
		return cached;
	} finally {
		clearTimeout(timer);
	}
};

const loadSignedInState = async () => {
	const generation = bootstrapGeneration;
	const [settings, auth, pendingAuth, authError] = await Promise.all([
		loadSettings(),
		loadAuth(),
		loadPendingAuth(),
		loadAuthError(),
	]);
	const authPending =
		!!pendingAuth && Date.now() - pendingAuth.startedAt < AUTH_TIMEOUT_MS;
	if (pendingAuth && !authPending) {
		await clearPendingAuth();
	}
	requireBootstrapGeneration(generation);
	if (!auth || auth.apiBaseUrl !== serverOrigin(settings.apiBaseUrl)) {
		return { settings, auth: null, bootstrap: null, authPending, authError };
	}

	await loadBootstrapCache(auth);
	requireBootstrapGeneration(generation);

	// Serve the cached bootstrap immediately so the popup opens without waiting
	// on the network, and refresh it in the background.
	if (bootstrapCache) {
		void refreshBootstrap(settings, auth).catch(() => undefined);
		return {
			settings,
			auth,
			bootstrap: bootstrapCache,
			authPending: false,
			authError: null,
		};
	}

	const bootstrap = await refreshBootstrap(settings, auth);
	return {
		settings,
		auth,
		bootstrap,
		authPending: false,
		authError: null,
	};
};

const requireSignedInState = async () => {
	await reconcileServer();
	const state = await loadSignedInState();
	if (!state.auth || !state.bootstrap) {
		throw new Error("Sign in to Cap first");
	}
	return state as {
		settings: ExtensionSettings;
		auth: ExtensionAuth;
		bootstrap: BootstrapData;
	};
};

// Pending floating-confirm prompts keyed by requestId; the recorded tab's
// overlay resolves them via a "confirm-result" request. Falls back to cancel
// after the timeout so a start never hangs forever on a prompt the user walked
// away from.
const recordingConfirmWaiters = new Map<string, (confirmed: boolean) => void>();
const CONFIRM_DECISION_TIMEOUT_MS = 2 * 60 * 1000;

const resolveRecordingConfirmation = (
	requestId: string,
	confirmed: boolean,
) => {
	const waiter = recordingConfirmWaiters.get(requestId);
	if (!waiter) return;
	recordingConfirmWaiters.delete(requestId);
	waiter(confirmed);
};

// Shows the floating confirm prompt on the recorded tab and waits for the
// user's decision. If the prompt cannot be shown (no tab, restricted page),
// the recording proceeds rather than being blocked by UI that never appeared.
const requestRecordingConfirmation = async (
	tabId: number | undefined,
	variant: MicrophoneWarningVariant,
): Promise<boolean> => {
	if (tabId === undefined) return true;

	const requestId = crypto.randomUUID();
	let settle: (confirmed: boolean) => void = () => undefined;
	const decision = new Promise<boolean>((resolve) => {
		settle = resolve;
	});
	const timer = globalThis.setTimeout(() => {
		recordingConfirmWaiters.delete(requestId);
		settle(false);
	}, CONFIRM_DECISION_TIMEOUT_MS);
	// Register before sending so a fast click cannot resolve before the waiter
	// exists.
	recordingConfirmWaiters.set(requestId, (confirmed) => {
		globalThis.clearTimeout(timer);
		settle(confirmed);
	});

	const delivered = await sendOverlay(tabId, {
		type: "overlay-confirm",
		requestId,
		variant,
	});
	if (!delivered) {
		globalThis.clearTimeout(timer);
		recordingConfirmWaiters.delete(requestId);
		return true;
	}
	return decision;
};

// Decides whether a recording start needs a mic warning. The silence check
// runs in the offscreen document, which has reliable mic access.
const resolveMicWarning = async (
	settings: ExtensionSettings,
): Promise<MicrophoneWarningVariant | null> => {
	if (!settings.microphoneWarning.enabled) return null;
	if (!settings.microphone.enabled) return "no-mic";
	const response = await sendOffscreen({
		target: "offscreen",
		type: "probe-microphone",
		microphone: settings.microphone,
	}).catch(() => null);
	if (!response?.ok || !response.micProbe) return null;
	if (!response.micProbe.available) return "unavailable";
	return response.micProbe.hasSound ? null : "no-sound";
};

// How long a start may sit in "creating" before it is abandoned. Nearly all
// of that time is the capture picker waiting on the user; one that was never
// answered (opened behind another window, on another Space) would otherwise
// hold the start, and every later Start click that joins it, forever.
const RECORDING_START_TIMEOUT_MS = 2 * 60 * 1000;
const RECORDING_START_CANCEL_GRACE_MS = 2_000;
const RECORDING_START_UNWIND_TIMEOUT_MS = 90_000;
const RECORDING_START_TIMEOUT_MESSAGE = "Nothing was chosen to share.";

let abandonPendingRecordingStart:
	| ((reason: "canceled" | "timeout") => void)
	| null = null;

// Asks the recorder to cancel, which unwinds a start that is past the picker
// (server round-trips, countdown) and deletes its server recording. A
// getDisplayMedia call still waiting on the capture picker cannot be aborted
// from script, so only a start still stuck there after a grace period gets its
// offscreen document closed: that destroys the pending request together with
// its picker, and the next start gets a fresh recorder. Closing a start that is
// past the picker would strand its server recording.
const abandonOffscreenStart = async (
	offscreenStart: Promise<unknown> | null,
) => {
	await sendOffscreen(
		{ target: "offscreen", type: "stop-recording" },
		{ createIfMissing: false },
	).catch(() => undefined);
	const grace = wait(RECORDING_START_CANCEL_GRACE_MS).then(() => false);
	const settled = offscreenStart
		? await Promise.race([
				offscreenStart.then(
					() => true,
					() => true,
				),
				grace,
			])
		: await grace;
	if (settled) return;
	const response = await sendOffscreen(
		{ target: "offscreen", type: "get-recording-status" },
		{ createIfMissing: false },
	).catch(() => null);
	if (
		response?.ok &&
		response.status?.phase === "creating" &&
		response.status.capturePending
	) {
		await closeOffscreenDocument();
		return;
	}
	// Past the picker the recorder is still unwinding its start, which ends
	// with its in-flight requests. A new start before then would be refused as
	// already active, so the cancel resolves only once it is done.
	if (offscreenStart) {
		await offscreenStart.then(
			() => undefined,
			() => undefined,
		);
		return;
	}
	const deadline = Date.now() + RECORDING_START_UNWIND_TIMEOUT_MS;
	while (Date.now() < deadline) {
		const current = await sendOffscreen(
			{ target: "offscreen", type: "get-recording-status" },
			{ createIfMissing: false },
		).catch(() => null);
		if (!current?.ok || current.status?.phase !== "creating") return;
		await wait(500);
	}
};

// Resolves with the recorder's start response, unless the start is abandoned
// first by the timeout or a cancel from the floating bar. Once abandoned, the
// recorder's own (late) reply is ignored: closing its document rejects it with
// a port error that would otherwise surface as a bogus failure.
// The request is built inside the race (it waits on the plan re-check) so a
// Cancel that lands before it is sent stops the start before the recorder
// opens a picker.
const raceRecordingStart = (
	buildRequest: () => Promise<StartRecordingRequest>,
) =>
	new Promise<OffscreenResponse>((resolve, reject) => {
		let abandoned = false;
		let settledResponse: OffscreenResponse | null = null;
		// Closing the recorder to dismiss a stuck picker fails the pending
		// request with the same port error a not-yet-listening recorder gives,
		// so an abandoned start must not be retried into a fresh recorder.
		const offscreenStart = buildRequest().then(
			(request): Promise<OffscreenResponse> | OffscreenResponse =>
				abandoned
					? { ok: false, canceled: true, error: "Recording canceled" }
					: sendOffscreen(request, { shouldRetry: () => !abandoned }),
		);
		const release = () => {
			globalThis.clearTimeout(timer);
			if (abandonPendingRecordingStart === abandon) {
				abandonPendingRecordingStart = null;
			}
		};
		const abandon = (reason: "canceled" | "timeout") => {
			if (abandoned) return;
			abandoned = true;
			release();
			void abandonOffscreenStart(offscreenStart).finally(async () => {
				// A start the recorder completed before the cancel reached it is
				// real: report what the recorder is doing now (the cancel's stop
				// may already have ended it) rather than a cancellation.
				if (settledResponse?.ok) {
					const current = await sendOffscreen(
						{ target: "offscreen", type: "get-recording-status" },
						{ createIfMissing: false },
					).catch(() => null);
					if (
						current?.ok &&
						current.status &&
						current.status.phase !== "idle" &&
						current.status.phase !== "creating"
					) {
						resolve({ ok: true, status: current.status });
						return;
					}
				}
				resolve(
					reason === "canceled"
						? { ok: false, canceled: true, error: "Recording canceled" }
						: { ok: false, error: RECORDING_START_TIMEOUT_MESSAGE },
				);
			});
		};
		const timer = globalThis.setTimeout(
			() => abandon("timeout"),
			RECORDING_START_TIMEOUT_MS,
		);
		abandonPendingRecordingStart = abandon;
		offscreenStart.then(
			(response) => {
				settledResponse = response;
				if (abandoned) return;
				release();
				resolve(response);
			},
			(error: unknown) => {
				if (abandoned) return;
				release();
				reject(error);
			},
		);
	});

const performRecordingStart = async (
	mode: RecordingMode,
	sourceTab?: chrome.tabs.Tab,
) => {
	const { settings, auth, bootstrap } = await requireSignedInState();
	const startBootstrap = refreshFreePlanForStart(settings, auth, bootstrap);
	externalCaptureAutoPipPending = false;
	const recordingSettings =
		settings.capture.recordingMode === mode
			? settings
			: rememberRecordingMode(settings, mode);
	if (recordingSettings !== settings) {
		await savePreferences(recordingSettings);
	}
	if (mode === "camera" && !recordingSettings.webcam.deviceId) {
		throw new Error("Select a camera before recording.");
	}
	if (isWebcamPreviewEnabled(recordingSettings)) {
		await allowWebcamPreview();
	}
	// A start from the embedded panel or the floating bar names the tab it was
	// clicked in, which is the page the user is looking at. getActiveTab
	// resolves against the last-focused window instead, which can be a
	// different window entirely (a second window, DevTools, a picture-in-
	// picture window); the mic warning then opens there, out of sight, while
	// the start waits on it. The standalone popup window's own tab is an
	// extension page, so it still falls back to the active tab.
	const tab =
		sourceTab && canInjectIntoTab(sourceTab) ? sourceTab : await getActiveTab();
	const tabId = tab?.id;

	// Shared mic gate: every start path (panel button and the floating bar)
	// funnels through here, so the warning is consistent. Run it before any
	// capture setup so declining leaves nothing to tear down.
	const micWarning = await resolveMicWarning(recordingSettings);
	if (micWarning) {
		const confirmed = await requestRecordingConfirmation(tabId, micWarning);
		if (!confirmed) {
			externalCaptureAutoPipPending = false;
			return {
				ok: false,
				canceled: true,
				error: "Recording canceled",
			} satisfies OffscreenResponse;
		}
	}

	const tabStreamId =
		mode === "tab" && tabId !== undefined
			? await getTabStreamId(tabId)
			: undefined;
	await showOverlayInTab(tab ?? null, recordingSettings, true);

	recoveryVideoId = undefined;
	const creatingStatus = { phase: "creating" } satisfies RecordingStatus;
	setRecordingStatusAndBroadcast(creatingStatus);
	// The manifest injects the bootstrap content script into every page at
	// document_idle and onInstalled covers tabs that predate the extension, so
	// no blanket re-injection is needed here; sendOverlay still injects
	// per-tab on demand and the bootstrap lazy-loads the overlay UI.
	try {
		return await raceRecordingStart(async () => ({
			target: "offscreen",
			type: "start-recording",
			mode,
			settings: recordingSettings,
			auth,
			bootstrap: await startBootstrap,
			tabId,
			tabStreamId,
		}));
	} catch (error) {
		// The recorder panel closes as soon as the status leaves "idle", so a
		// silent reset would leave the user with no feedback at all. Broadcast
		// the failure so the panel reopens and shows it.
		setRecordingStatusAndBroadcast({
			phase: "error",
			message: error instanceof Error ? error.message : String(error),
		});
		externalCaptureAutoPipPending = false;
		throw error;
	}
};

const startRecording = (mode: RecordingMode, sourceTab?: chrome.tabs.Tab) => {
	if (recordingStartInFlight) return recordingStartInFlight;
	const pending = performRecordingStart(mode, sourceTab);
	const tracked = pending.finally(() => {
		if (recordingStartInFlight === tracked) {
			recordingStartInFlight = null;
		}
	});
	recordingStartInFlight = tracked;
	return tracked;
};

const startRecordingWithStatusUpdates = async (
	mode: RecordingMode,
	sourceTab?: chrome.tabs.Tab,
): Promise<ServiceWorkerResponse> => {
	const response = await startRecording(mode, sourceTab);
	if (response.ok && response.status) {
		setRecordingStatusAndBroadcast(response.status);
		if (isRecordingPreviewStatus(response.status)) {
			const settings = await loadSettings();
			if (isWebcamPreviewEnabled(settings)) {
				await allowWebcamPreview();
				await showOverlayInActiveTab(settings, true);
			}
		}
	} else if (!response.ok && !response.canceled) {
		// Surface real failures: the panel already closed on "creating", so
		// this broadcast is what reopens it with the error message.
		setRecordingStatusAndBroadcast({
			phase: "error",
			message: response.error,
		});
	} else {
		setRecordingStatusAndBroadcast({ phase: "idle" });
		await saveWebcamPreviewDismissed(true);
		await broadcastOverlayHide();
	}
	return response.ok
		? { ok: true, status: response.status }
		: { ok: false, error: response.error, canceled: response.canceled };
};

const forwardToOffscreen = (type: OffscreenRequest["type"]) =>
	sendOffscreen({ target: "offscreen", type } as OffscreenRequest);

const syncRecordingStatus = async () => {
	const initialStatus = recordingStatus;
	const hasDocument = await hasOffscreenDocument();
	if (recordingStatus !== initialStatus) return recordingStatus;
	if (!hasDocument) {
		if (
			isActiveRecordingStatus(recordingStatus) ||
			(recordingStatus.phase === "creating" && !recordingStartInFlight)
		) {
			void runRecovery({ kind: "sweep" }).catch(() => undefined);
			setRecordingStatusAndBroadcast({ phase: "idle" });
		} else {
			// A restarted service worker boots as "idle" while session storage may
			// still hold the previous life's status; rewrite it so no tab keeps
			// rendering a recording bar for a recorder that no longer exists.
			void loadSharedRecordingState()
				.then((state) => {
					if (state && state.status.phase !== recordingStatus.phase) {
						setRecordingStatus(recordingStatus);
					}
				})
				.catch(() => undefined);
		}
		return recordingStatus;
	}
	const response = await sendOffscreen(
		{ target: "offscreen", type: "get-recording-status" },
		{ createIfMissing: false },
	);
	if (recordingStatus !== initialStatus) return recordingStatus;
	if (response.ok && response.status) {
		if (
			recordingStatus.phase === "creating" &&
			response.status.phase === "idle" &&
			recordingStartInFlight
		) {
			return recordingStatus;
		}
		// A restarted service worker boots as "idle" even while the offscreen
		// document is still recording. Broadcast phase changes so open tabs
		// (the floating bar in particular) catch back up.
		if (response.status.phase !== recordingStatus.phase) {
			setRecordingStatusAndBroadcast(response.status);
		} else {
			setRecordingStatus(response.status);
		}
	}
	return recordingStatus;
};

const stopRecordingAndOpenDestination = async () => {
	const response = await forwardToOffscreen("stop-recording");
	if (response.ok && response.status) {
		setRecordingStatus(response.status);
		if (!isCapturingRecordingStatus(response.status)) {
			externalCaptureAutoPipPending = false;
			// The next status broadcast retries a failed hide, so a storage error
			// here must not keep the upload tab from opening.
			await ensureNonCaptureOverlaysHidden().catch(() => undefined);
		}
		void openRecordingDestination(response.status).catch(() => undefined);
	}
	return response;
};

const cancelRecordingStart = async () => {
	if (abandonPendingRecordingStart) {
		abandonPendingRecordingStart("canceled");
		return recordingStatus;
	}
	// A restarted worker has lost the pending start's handle and timeout,
	// but the recorder still reports the start, so cancel it directly.
	const currentStatus = await syncRecordingStatus().catch(
		() => recordingStatus,
	);
	if (currentStatus.phase === "creating") {
		await abandonOffscreenStart(null);
		setRecordingStatusAndBroadcast({ phase: "idle" });
	}
	return recordingStatus;
};

const toggleRecordingFromCommand = async (tab?: chrome.tabs.Tab) => {
	const currentStatus = await syncRecordingStatus().catch(
		() => recordingStatus,
	);
	if (isCapturingRecordingStatus(currentStatus)) {
		await stopRecordingAndOpenDestination();
		return;
	}
	if (currentStatus.phase === "creating") {
		await cancelRecordingStart();
		return;
	}
	if (isActiveRecordingStatus(currentStatus)) {
		return;
	}
	try {
		const settings = await loadSettings();
		await startRecordingWithStatusUpdates(settings.capture.recordingMode, tab);
	} catch {
		const sharedUi = await loadSharedUiState().catch(() => null);
		if (recordingStatus.phase !== "error" && !sharedUi?.panelOpen) {
			await openRecorderPanel(tab);
		}
	}
};

const togglePauseFromCommand = async () => {
	const currentStatus = await syncRecordingStatus().catch(
		() => recordingStatus,
	);
	if (currentStatus.phase !== "recording" && currentStatus.phase !== "paused") {
		return;
	}
	const response = await forwardToOffscreen(
		currentStatus.phase === "recording"
			? "pause-recording"
			: "resume-recording",
	);
	if (response.ok && response.status) {
		setRecordingStatusAndBroadcast(response.status);
	}
};

const toggleMicrophoneMuteFromCommand = async () => {
	const currentStatus = await syncRecordingStatus().catch(
		() => recordingStatus,
	);
	if (
		!isCapturingRecordingStatus(currentStatus) ||
		!("microphone" in currentStatus) ||
		!currentStatus.microphone
	) {
		return;
	}
	const response = await sendOffscreen({
		target: "offscreen",
		type: "toggle-microphone-mute",
	});
	if (response.ok && response.status) {
		setRecordingStatusAndBroadcast(response.status);
	}
};

const syncActivePreview = async (tabId?: number) => {
	const currentStatus = await syncRecordingStatus().catch(
		() => recordingStatus,
	);
	const settings = await loadSettings();
	const recording = isRecordingPreviewStatus(currentStatus);
	// A focus event can see the panel as closed just before its opening
	// toggle commits. Only an explicit close or stop should hide the preview.
	if (!(await shouldShowWebcamPreview(settings, recording))) return;
	const tab = tabId === undefined ? await getActiveTab() : await getTab(tabId);
	const shown = await sendWebcamPreview(tab, settings, recording);
	if (!shown && (await shouldShowWebcamPreview(settings, recording))) {
		await enterActivePreviewAutoPip();
	}
};

const launchWebAuthFlow = (url: string) =>
	new Promise<string>((resolve, reject) => {
		chrome.identity.launchWebAuthFlow(
			{ url, interactive: true },
			(responseUrl) => {
				if (chrome.runtime.lastError || !responseUrl) {
					reject(
						new Error(
							chrome.runtime.lastError?.message ??
								"The sign-in window was closed",
						),
					);
					return;
				}
				resolve(responseUrl);
			},
		);
	});

// Chrome rejects a second interactive auth flow while one is open, so a
// repeat click must not relaunch; the open window stays authoritative.
let authFlowInFlight: symbol | null = null;

const beginAuthFlow = async (settings: ExtensionSettings) => {
	if (authFlowInFlight) return;
	// Claimed synchronously: the guard sits before several awaits (storage,
	// the createAuthStart round trip), so a second click in that window would
	// otherwise launch a duplicate interactive flow that Chrome rejects.
	const flow = Symbol();
	authFlowInFlight = flow;

	let authStart: Awaited<ReturnType<typeof createAuthStart>>;
	try {
		authStart = await createAuthStart(settings);
		await queueAuthWrite(async () => {
			if (
				authFlowInFlight !== flow ||
				serverOrigin((await loadSettings()).apiBaseUrl) !==
					serverOrigin(settings.apiBaseUrl)
			)
				throw new Error("The Cap URL changed. Sign in again.");
			await clearAuthError();
			await savePendingAuth({
				state: authStart.state,
				redirectUri: authStart.redirectUri,
				startedAt: Date.now(),
			});
		});
	} catch (error) {
		if (authFlowInFlight === flow) authFlowInFlight = null;
		throw error;
	}
	// launchWebAuthFlow keeps the whole exchange inside an isolated auth
	// window: the minted key only travels in the intercepted redirect, never
	// through a regular tab's URL bar, browser history, or the tabs API that
	// co-installed extensions can observe.
	void launchWebAuthFlow(authStart.url)
		.then(async (responseUrl) => {
			const auth = {
				...parseAuthResponse(responseUrl, authStart.state),
				apiBaseUrl: serverOrigin(settings.apiBaseUrl),
			};
			await queueAuthWrite(async () => {
				const current = await loadSettings();
				const pending = await loadPendingAuth();
				if (
					authFlowInFlight !== flow ||
					pending?.state !== authStart.state ||
					serverOrigin(current.apiBaseUrl) !== auth.apiBaseUrl
				) {
					void revokeAuth(auth).catch(() => undefined);
					return;
				}
				const previousAuth = await bindStoredAuth();
				await resetBootstrapCache();
				await clearAuthError();
				await saveAuth(auth);
				if (
					previousAuth &&
					(previousAuth.apiBaseUrl !== auth.apiBaseUrl ||
						previousAuth.authApiKey !== auth.authApiKey)
				)
					void revokeAuth(previousAuth).catch(() => undefined);
				void refreshBootstrap(settings, auth).catch(() => undefined);
			});
		})
		.catch(async (error: unknown) => {
			// This rejection has no open message channel to land in; persist it
			// so the popup's pending-auth poll can show the failure instead of
			// silently snapping back to the sign-in button.
			await queueAuthWrite(async () => {
				if (authFlowInFlight === flow)
					await saveAuthError(
						error instanceof Error ? error.message : String(error),
					);
			}).catch(() => undefined);
		})
		.finally(() =>
			queueAuthWrite(async () => {
				if (authFlowInFlight !== flow) return;
				authFlowInFlight = null;
				await clearPendingAuth();
			}).catch(() => undefined),
		);
};

const handlePreviewReady = async (tabId?: number) => {
	if (tabId === undefined) return;
	if (pendingPreviewTabId !== null && pendingPreviewTabId !== tabId) return;
	// Hand-offs to another tab always go through showOverlayInTab, which marks
	// the tab pending. A preview that opened on its own somewhere else (a
	// background tab whose overlay loaded when the recording started) must not
	// take the camera away from the tab it was placed in.
	if (
		pendingPreviewTabId === null &&
		activePreviewTabId !== null &&
		activePreviewTabId !== tabId
	) {
		await hidePreviewTab(tabId);
		return;
	}
	activePreviewTabId = tabId;
	pendingPreviewTabId = null;
	await hidePreviewTabsExcept(tabId);
	if (!browserWindowFocused || externalCaptureAutoPipPending) {
		await enterActivePreviewAutoPip();
	}
};

const handlePreviewError = async (
	tabId: number | undefined,
	reason: CameraPreviewErrorReason,
) => {
	if (tabId === undefined) return;
	if (pendingPreviewTabId === tabId) {
		pendingPreviewTabId = null;
	}

	const fallbackTabId =
		activePreviewTabId !== null && activePreviewTabId !== tabId
			? activePreviewTabId
			: null;

	if (reason === "permissions-policy" && fallbackTabId !== null) {
		await hidePreviewTab(tabId);
		await enterActivePreviewAutoPip();
	}
};

const handleCaptureSource = async (source: RecordingCaptureSource) => {
	if (isBrowserCaptureSource(source)) {
		externalCaptureAutoPipPending = false;
		const tabId = await findCapturedBrowserTabId(source);
		if (tabId !== null) {
			await focusTab(tabId);
			await syncActivePreview(tabId);
		}
		await exitActivePreviewAutoPip();
		return;
	}

	if (!shouldAutoPipCaptureSource(source)) {
		externalCaptureAutoPipPending = false;
		return;
	}

	externalCaptureAutoPipPending = true;
	await enterActivePreviewAutoPip();
};

const handleRequest = async (
	message: ServiceWorkerRequest,
	sender: chrome.runtime.MessageSender,
): Promise<ServiceWorkerResponse> => {
	if (message.type === "recording-sound-settings")
		return { ok: true, settings: await loadSettings() };
	if (message.type === "recording-recovery") {
		if (sender.url !== chrome.runtime.getURL(OFFSCREEN_URL))
			return { ok: false, error: "Expected the recorder." };
		await runRecovery(message.action);
		return { ok: true };
	}
	if (message.type === "refresh-recovery") {
		await runRecovery({ kind: "sweep" });
		return { ok: true };
	}
	if (message.type === "remove-recovery") {
		if (
			!isRecorderHostSender(sender) ||
			!sender.url ||
			new URL(sender.url).pathname !== "/options.html"
		)
			return { ok: false, error: "Expected Settings." };
		await runRecovery({ kind: "remove", sessionId: message.sessionId });
		return { ok: true };
	}
	if (message.type === "auth-start") {
		const settings = await loadSettings();
		await beginAuthFlow(settings);
		return { ok: true, auth: null, authPending: true, settings };
	}

	if (message.type === "auth-revoke") {
		return queueAuthWrite(async () => {
			const settings = await loadSettings();
			const auth = await bindStoredAuth();
			if (auth) {
				try {
					await revokeAuth(auth);
				} catch (error) {
					// A definitive 4xx means the server saw the request and the key
					// is unusable or already gone, so clearing local state is right.
					// Anything else (network failure, timeout, 5xx) leaves a live
					// key on the server; keep the session and surface the failure
					// instead of pretending the sign-out worked.
					const status = error instanceof ApiRequestError ? error.status : null;
					if (status === null || status >= 500) {
						throw new Error(
							"Could not reach Cap to revoke this sign-in. Check your connection and try again.",
						);
					}
				}
			}
			authFlowInFlight = null;
			await clearAuthError();
			await clearAuth();
			await resetBootstrapCache();
			await clearPendingAuth();
			return { ok: true as const, auth: null, settings };
		});
	}

	if (message.type === "bootstrap") {
		await reconcileServer();
		const generation = bootstrapGeneration;
		const state = await loadSignedInState();
		await syncRecordingStatus().catch(() => recordingStatus);
		requireBootstrapGeneration(generation);
		return {
			ok: true,
			auth: state.auth,
			authPending: state.authPending,
			authError: state.authError,
			bootstrap: state.bootstrap ?? undefined,
			cameraDevices: cameraDevicesCache,
			microphoneDevices: microphoneDevicesCache,
			settings: state.settings,
			status: recordingStatus,
		};
	}

	if (message.type === "get-overlay-settings") {
		const [settings, currentStatus] = await Promise.all([
			loadSettings(),
			syncRecordingStatus().catch(() => recordingStatus),
		]);
		return { ok: true, settings, status: currentStatus };
	}

	if (message.type === "get-camera-devices") {
		return { ok: true, cameraDevices: cameraDevicesCache };
	}

	if (message.type === "get-media-devices") {
		await refreshMediaDevicesFromOffscreen();
		return {
			ok: true,
			cameraDevices: cameraDevicesCache,
			microphoneDevices: microphoneDevicesCache,
			mediaPermissions: mediaPermissionsCache,
		};
	}

	if (message.type === "camera-devices-updated") {
		// Pages that enumerate from a context without device labels (the camera
		// preview iframe) publish an empty list; let it through only when nothing
		// is cached yet so it cannot wipe a populated list.
		if (message.devices.length > 0 || cameraDevicesCache.length === 0) {
			cameraDevicesCache = message.devices;
			broadcastCameraDevices(cameraDevicesCache);
		}
		return { ok: true, cameraDevices: cameraDevicesCache };
	}

	if (message.type === "start-recording") {
		return startRecordingWithStatusUpdates(message.mode, sender.tab);
	}

	if (message.type === "cancel-recording-start") {
		return { ok: true, status: await cancelRecordingStart() };
	}

	if (message.type === "stop-recording") {
		const response = await stopRecordingAndOpenDestination();
		return response.ok
			? { ok: true, status: response.status }
			: { ok: false, error: response.error };
	}

	if (message.type === "retry-upload") {
		if (retryInFlight)
			throw new Error("An upload retry is already in progress.");
		retryInFlight = true;
		try {
			await authWrites;
			const [settings, auth, entries] = await Promise.all([
				loadSettings(),
				loadAuth(),
				loadFailedRecordings(),
			]);
			if (!auth)
				return { ok: false, error: "Sign in to Cap to retry this upload." };
			const matches = entries.filter(
				(entry) =>
					entry.videoId === message.videoId &&
					(message.sessionId === undefined ||
						entry.sessionId === message.sessionId),
			);
			if (matches.length > 1)
				return {
					ok: false,
					error: "Choose the recording in Recovered recordings in Settings.",
				};
			const failed = matches[0];
			if (!failed?.videoId)
				return {
					ok: false,
					error: "This recording is no longer available to retry.",
				};
			if (
				failed.partial ||
				failed.userId !== auth.userId ||
				failed.apiOrigin !== new URL(settings.apiBaseUrl).origin
			)
				return {
					ok: false,
					error: "Sign in to the original Cap account to retry this upload.",
				};
			const response = await sendOffscreen({
				target: "offscreen",
				type: "retry-upload",
				failed,
				settings,
				auth,
			});
			if (response.ok && response.status) {
				setRecordingStatusAndBroadcast(response.status);
			}
			return response.ok
				? { ok: true, status: response.status }
				: { ok: false, error: response.error };
		} finally {
			retryInFlight = false;
		}
	}

	if (message.type === "get-recording-status") {
		const currentStatus = await syncRecordingStatus().catch(
			() => recordingStatus,
		);
		if (!bootstrapCache) {
			const generation = bootstrapGeneration;
			const auth = await loadAuth();
			requireBootstrapGeneration(generation);
			if (auth) await loadBootstrapCache(auth);
		}
		return {
			ok: true,
			status: currentStatus,
			plan: bootstrapCache?.plan,
		};
	}

	if (message.type === "open-recorder-panel") {
		await openRecorderPanel(sender.tab);
		return { ok: true };
	}

	if (message.type === "show-recorder-panel") {
		if (!sender.tab || !isRecorderHostSender(sender)) {
			return { ok: false, error: "Unauthorized" };
		}
		await showRecorderPanelInTab(sender.tab);
		return { ok: true };
	}

	if (
		message.type === "pause-recording" ||
		message.type === "resume-recording" ||
		message.type === "restart-recording"
	) {
		const response = await sendOffscreen({ ...message, target: "offscreen" });
		if (response.ok && response.status) {
			setRecordingStatusAndBroadcast(response.status);
		}
		return response.ok
			? { ok: true, status: response.status }
			: { ok: false, error: response.error };
	}

	if (message.type === "toggle-microphone-mute") {
		const response = await sendOffscreen({
			target: "offscreen",
			type: "toggle-microphone-mute",
			muted: message.muted,
		});
		if (response.ok && response.status) {
			setRecordingStatusAndBroadcast(response.status);
		}
		return response;
	}

	if (message.type === "open-options") {
		chrome.tabs.create({ url: chrome.runtime.getURL("options.html") });
		return { ok: true };
	}

	if (message.type === "open-how-it-works") {
		chrome.tabs.create({ url: chrome.runtime.getURL("how-it-works.html") });
		return { ok: true };
	}

	if (message.type === "close-extension-ui") {
		await closeAllExtensionUi();
		return { ok: true };
	}

	if (message.type === "save-preferences") {
		return { ok: true, settings: await savePreferences(message.settings) };
	}
	if (message.type === "settings-updated" || message.type === "save-options") {
		const fromOptions =
			message.type === "save-options" &&
			isRecorderHostSender(sender) &&
			sender.url &&
			new URL(sender.url).pathname === "/options.html";
		let signOutWarning: string | undefined;
		const settings = fromOptions
			? await queueAuthWrite(async () => {
					const next = {
						...message.settings,
						apiBaseUrl: effectiveApiBaseUrl(message.settings.apiBaseUrl),
					};
					const origin = serverOrigin(next.apiBaseUrl);
					const saved = (await loadSettings()).apiBaseUrl;
					let previousOrigin: string | null = null;
					try {
						previousOrigin = serverOrigin(saved);
					} catch {}
					const auth = await bindStoredAuth();
					if (previousOrigin !== origin) {
						const current: OffscreenResponse = (await hasOffscreenDocument())
							? await sendOffscreenRuntimeMessage({
									target: "offscreen",
									type: "get-recording-status",
								})
							: { ok: true, status: { phase: "idle" } };
						if (
							recordingStartInFlight ||
							retryInFlight ||
							!current.ok ||
							current.retryInProgress ||
							!current.status ||
							current.status.phase === "creating" ||
							isActiveRecordingStatus(current.status)
						)
							throw new Error(
								"Change the Cap URL after your recording finishes uploading.",
							);
						const pending = authFlowInFlight || (await loadPendingAuth());
						authFlowInFlight = null;
						await clearPendingAuth();
						if (pending)
							await saveAuthError("The Cap URL changed. Sign in again.");
						else await clearAuthError();
					}
					signOutWarning = await signOutOfOtherServer(next, auth);
					await saveSettings(next);
					return next;
				})
			: await savePreferences(message.settings);
		if (isWebcamPreviewEnabled(settings)) {
			await allowWebcamPreview();
			await showOverlayInActiveTab(
				settings,
				isRecordingPreviewStatus(recordingStatus),
			);
		} else await broadcastOverlayHide();
		return { ok: true, settings, signOutWarning };
	}

	if (message.type === "close-webcam-preview") {
		const settings = await loadSettings();
		await saveWebcamPreviewDismissed(true);
		await broadcastOverlayHide();
		return { ok: true, settings };
	}

	if (message.type === "register-overlay-token") {
		// Tokens may only come from content scripts or Cap's own pages hosting
		// the overlay. Other extension pages are excluded so a web-accessible
		// page embedded by a hostile site cannot authorise itself.
		if (!isWebPageSender(sender) && !isRecorderHostSender(sender)) {
			return { ok: false, error: "Unauthorized" };
		}
		await registerOverlayToken(message.token);
		return { ok: true };
	}

	if (message.type === "validate-overlay-token") {
		return { ok: true, valid: await isOverlayTokenRegistered(message.token) };
	}

	if (message.type === "connect-camera-preview") {
		const allowed = await isCameraPreviewRequestAllowed(
			sender,
			message.sessionId,
		);
		if (!allowed) {
			return { ok: false, error: "Camera preview is not authorized." };
		}
		const response = await sendOffscreen({
			target: "offscreen",
			type: "connect-camera-preview",
			sessionId: message.sessionId,
			settings: message.settings,
			offer: message.offer,
		});
		if (!response.ok) return { ok: false, error: response.error };
		cameraPreviewsDisconnected = false;
		return { ok: true, answer: response.answer };
	}

	if (message.type === "disconnect-camera-preview") {
		const response = await sendOffscreen(
			{
				target: "offscreen",
				type: "disconnect-camera-preview",
				sessionId: message.sessionId,
			},
			{ createIfMissing: false },
		);
		return response.ok ? { ok: true } : { ok: false, error: response.error };
	}

	if (message.type === "camera-preview-event") {
		const tabId = sender.tab?.id;
		if (
			tabId === undefined ||
			!(await isCameraPreviewEventAllowed(sender, message.token))
		) {
			return { ok: false, error: "Unauthorized" };
		}
		chrome.tabs.sendMessage(
			tabId,
			{
				source: "cap-extension-camera-preview",
				token: message.token,
				event: message.event,
			} satisfies CameraPreviewEventRelay,
			() => {
				void chrome.runtime.lastError;
			},
		);
		return { ok: true };
	}

	if (message.type === "webcam-preview-ready") {
		await handlePreviewReady(sender.tab?.id);
		return { ok: true };
	}

	if (message.type === "confirm-result") {
		resolveRecordingConfirmation(message.requestId, message.confirmed);
		return { ok: true };
	}

	if (message.type === "show-countdown") {
		await broadcastOverlayCountdown(
			message.seconds,
			message.durationMs,
			message.endsAt,
			message.tabId,
		);
		return { ok: true };
	}

	if (message.type === "hide-recording-start-overlays") {
		await broadcastOverlayHide();
		return { ok: true };
	}

	if (message.type === "recording-capture-source") {
		await handleCaptureSource(message.source);
		return { ok: true };
	}

	if (message.type === "webcam-preview-error") {
		await handlePreviewError(sender.tab?.id, message.reason);
		return { ok: true };
	}

	return { ok: false, error: "Unknown request" };
};

const showLateRecovery = async (status: RecordingStatus) => {
	while (recordingStartInFlight)
		await recordingStartInFlight.catch(() => undefined);
	if (
		status.phase !== "error" ||
		!status.videoId ||
		status.videoId !== recoveryVideoId
	)
		return;
	setRecordingStatus(status);
	await openRecordingDestination(status);
};

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
	if (isRecordingStatusBroadcast(message)) {
		if (message.openRecovery === "late") {
			void showLateRecovery(message.status).catch(() => undefined);
			return false;
		}
		recoveryVideoId =
			message.status.phase === "error" ? message.status.videoId : undefined;
		setRecordingStatusAndBroadcast(message.status);
		if (isCapturingRecordingStatus(message.status)) return false;

		externalCaptureAutoPipPending = false;
		const { status, openRecovery } = message;
		const opensPage =
			status.phase === "completed" ||
			(status.phase === "error" && Boolean(openRecovery));
		const shouldHide =
			overlayHideInFlight !== null || needsNonCaptureOverlayHide();
		if (!shouldHide && !opensPage) {
			sendResponse({ ok: true });
			return false;
		}
		void (async () => {
			if (!opensPage) {
				await ensureNonCaptureOverlaysHidden();
				return;
			}
			// Nothing may be broadcast after this, so a failed hide must not keep
			// the page from opening.
			await ensureNonCaptureOverlaysHidden().catch(() => undefined);
			if (status.phase === "error") {
				await openRecordingDestination(status);
				return;
			}
			if (status.phase !== "completed" || !status.videoId) return;
			const tabId = await getUploadProgressTabId(status.videoId);
			if (tabId === null) return;
			setUploadProgressTab(null);
			await updateTab(tabId, status.shareUrl);
		})()
			.then(() => sendResponse({ ok: true }))
			.catch(() => sendResponse({ ok: false }));
		return true;
	}

	if (!isServiceWorkerRequest(message)) return false;

	handleRequest(message, _sender)
		.then(sendResponse)
		.catch((error: unknown) => {
			sendResponse({
				ok: false,
				error: error instanceof Error ? error.message : String(error),
			} satisfies ServiceWorkerResponse);
		});

	return true;
});

chrome.runtime.onInstalled.addListener((details) => {
	if (details.reason === "update") {
		void queueAuthWrite(bindStoredAuth).catch(() => undefined);
		void runRecovery({ kind: "sweep" }).catch(() => undefined);
	}
	void updateActionForStatus(recordingStatus);
	void injectOverlayIntoOpenTabs();
	if (details.reason === "install") {
		void createTab(chrome.runtime.getURL("welcome.html")).catch(
			() => undefined,
		);
	}
});

chrome.action.onClicked.addListener((tab) => {
	void syncRecordingStatus()
		.catch(() => recordingStatus)
		.then((currentStatus) => {
			if (isCapturingRecordingStatus(currentStatus)) {
				return stopRecordingAndOpenDestination().then(() => undefined);
			}
			return openRecorderPanel(tab);
		})
		.catch(() => undefined);
});

chrome.commands.onCommand.addListener((command, tab) => {
	if (command === "toggle-recording") {
		void toggleRecordingFromCommand(tab).catch(() => undefined);
	} else if (command === "toggle-pause") {
		void togglePauseFromCommand().catch(() => undefined);
	} else if (command === "toggle-microphone-mute") {
		void toggleMicrophoneMuteFromCommand().catch(() => undefined);
	}
});

chrome.tabs.onActivated.addListener(({ tabId }) => {
	void syncActivePreview(tabId).catch(() => undefined);
});

chrome.windows.onFocusChanged.addListener((windowId) => {
	if (windowId === chrome.windows.WINDOW_ID_NONE) {
		browserWindowFocused = false;
		void enterActivePreviewAutoPip();
		return;
	}
	browserWindowFocused = true;
	externalCaptureAutoPipPending = false;
	void exitActivePreviewAutoPip()
		.then(() => syncActivePreview())
		.catch(() => undefined);
});

chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
	if (changeInfo.status === "complete" && tab.active) {
		void syncActivePreview(tabId).catch(() => undefined);
	}
});

chrome.tabs.onRemoved.addListener((tabId) => {
	if (activePreviewTabId === tabId) {
		activePreviewTabId = null;
	}
	if (pendingPreviewTabId === tabId) {
		pendingPreviewTabId = null;
	}
});
