import { recoverRecordingSpoolSession } from "@cap/recorder-core";
import { isRecordingStatusBroadcast } from "../shared/messages";
import { enablePrimaryAction } from "../shared/primary-action";
import { sendServiceWorkerMessage } from "../shared/runtime";
import {
	COMPLETED_SPOOLS_KEY,
	FAILED_RECORDINGS_KEY,
	type FailedRecording,
	loadFailedRecordings,
	loadSharedRecordingState,
	PARTIAL_RETRY_MESSAGE,
	RECORDING_STATE_KEY,
	recoveryVerificationUrl,
} from "../shared/storage";
import type { RecordingStatus } from "../shared/types";
import "./styles.css";

// Live updates arrive via status broadcasts and the session-storage mirror;
// the poll only reconciles drift, so it can be slow instead of forcing a
// service-worker -> offscreen round trip several times a second.
const POLL_INTERVAL_MS = 2000;
const REDIRECT_DELAY_MS = 1600;
// After a retry starts (or its message channel dies with the service
// worker), live broadcasts from the offscreen document decide the outcome.
// Only declare failure if no fresh status shows up for this long.
const RETRY_STATUS_TIMEOUT_MS = 45_000;
const RETRY_SILENT_FAILURE_MESSAGE =
	"The retry did not report any progress. It may still be running - check your Caps before retrying again.";

type ActiveStatus = Extract<
	RecordingStatus,
	{ phase: "recording" | "paused" | "uploading" }
>;
type ErrorStatus = Extract<RecordingStatus, { phase: "error" }>;
type RecoveryMatch = FailedRecording | null | "ambiguous";
type StageMode = "waiting" | "uploading" | "finalizing" | "completed" | "error";

const byId = <T extends Element>(id: string): T => {
	const element = document.getElementById(id);
	if (!element) throw new Error(`Missing element: ${id}`);
	return element as unknown as T;
};

const stage = byId<HTMLElement>("stage");
const titleElement = byId<HTMLElement>("upload-title");
const detailElement = byId<HTMLElement>("upload-detail");
const metaElement = byId<HTMLElement>("upload-meta");
const percentValue = byId<HTMLElement>("percent-value");
const squiggleProgress = byId<SVGPathElement>("squiggle-progress");
const shareLink = byId<HTMLAnchorElement>("share-link");
const errorActions = byId<HTMLElement>("error-actions");
const retryButton = byId<HTMLButtonElement>("retry-upload");
const downloadButton = byId<HTMLButtonElement>("download-recording");

const urlVideoId = new URL(window.location.href).searchParams.get("videoId");

let mode: StageMode = "waiting";
let redirecting = false;
// Locks the retry button while a retry request is in flight; live status
// renders are never suppressed by it.
let retrying = false;
// Set while a retry waits for its first fresh status: the pre-retry error is
// still mirrored in session storage and must not repaint over the retry UI.
let retryPendingFreshStatus = false;
let retryWatchdog: number | null = null;
let targetPercent = 0;
let displayedPercent = 0;
let activeStateKey = "";
let lastTitleKey = "";
let consecutivePollFailures = 0;
let currentErrorVideoId: string | null = null;
let currentErrorSessionId: string | undefined;
let currentErrorVerificationUrl: string | undefined;
let recoveryLookup = 0;
let restoredFromStorage = false;
let restoredRecoveryKey: string | null = null;
let recoveryReadPending = false;
let liveRecovery: {
	status: ErrorStatus;
	sessionId?: string;
	match?: RecoveryMatch;
	ambiguous?: boolean;
	retryMessage?: string;
} | null = null;
let partialRetrySessionId: string | undefined;
let partialLiveVerificationUrl: string | undefined;
let recoveryVideoId: string | null = null;
let frameHandle: number | null = null;
let lastPercentText: string | null = null;
let lastDashOffset: string | null = null;

const setMode = (next: StageMode) => {
	if (mode === next) return;
	mode = next;
	stage.dataset.mode = next;
};

const applyStageState = (key: string, title: string, detail: string) => {
	if (activeStateKey === key) return;
	activeStateKey = key;
	titleElement.textContent = title;
	detailElement.textContent = detail;
};

const formatBytes = (bytes: number) => {
	if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(2)} GB`;
	if (bytes >= 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
	if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
	return `${Math.max(0, Math.round(bytes))} B`;
};

// The title is driven by the status handlers (which keep firing in
// background tabs) instead of the rAF loop, which the browser suspends for
// hidden tabs and which stops once the status is terminal.
const syncTabTitle = () => {
	const percent = Math.round(targetPercent);
	const key =
		mode === "uploading" || mode === "finalizing" ? `${mode}:${percent}` : mode;
	if (key === lastTitleKey) return;
	lastTitleKey = key;
	if (mode === "completed") {
		document.title = "Ready - Cap";
		return;
	}
	if (mode === "error") {
		document.title = "Upload needs attention - Cap";
		return;
	}
	if (mode === "waiting") {
		document.title = "Uploading - Cap";
		return;
	}
	document.title = `Uploading ${percent}% - Cap`;
};

const applyPercentDom = () => {
	const percentText = `${Math.floor(displayedPercent)}%`;
	if (percentText !== lastPercentText) {
		lastPercentText = percentText;
		percentValue.textContent = percentText;
	}
	const dashOffset =
		mode === "waiting"
			? ""
			: `${100 - Math.min(100, Math.max(0, displayedPercent))}`;
	if (dashOffset !== lastDashOffset) {
		lastDashOffset = dashOffset;
		squiggleProgress.style.strokeDashoffset = dashOffset;
	}
};

const syncFrame = () => {
	frameHandle = null;
	const delta = targetPercent - displayedPercent;
	displayedPercent =
		Math.abs(delta) < 0.05 ? targetPercent : displayedPercent + delta * 0.085;
	applyPercentDom();
	// Once a terminal status has settled there is nothing left to animate;
	// renderStatus restarts the loop when a new active status arrives.
	if (
		(mode === "completed" || mode === "error") &&
		displayedPercent === targetPercent
	) {
		return;
	}
	frameHandle = window.requestAnimationFrame(syncFrame);
};

const ensureFrameLoop = () => {
	if (frameHandle !== null) return;
	frameHandle = window.requestAnimationFrame(syncFrame);
};

const getOverallPercent = (status: ActiveStatus) => {
	if (status.uploadStatus?.status === "uploadingVideo") {
		return status.uploadStatus.progress;
	}
	if (!status.upload || status.upload.totalBytes === 0) return 0;
	return (status.upload.uploadedBytes / status.upload.totalBytes) * 100;
};

const hideErrorActions = () => {
	currentErrorVideoId = null;
	currentErrorSessionId = undefined;
	currentErrorVerificationUrl = undefined;
	retryButton.hidden = true;
	errorActions.hidden = true;
};

const renderActiveStatus = (status: ActiveStatus) => {
	hideErrorActions();
	shareLink.hidden = true;
	targetPercent = Math.max(
		targetPercent,
		Math.min(100, getOverallPercent(status)),
	);
	const totalBytes = status.upload?.totalBytes ?? 0;
	const uploadedBytes = status.upload?.uploadedBytes ?? 0;
	metaElement.textContent =
		totalBytes > 0
			? `${formatBytes(uploadedBytes)} of ${formatBytes(totalBytes)}`
			: "";
	metaElement.hidden = totalBytes === 0;

	if (status.phase === "recording") {
		setMode("uploading");
		applyStageState(
			"recording",
			"Still recording",
			"Your Cap streams to the cloud while you record.",
		);
		return;
	}
	if (status.phase === "paused") {
		setMode("uploading");
		applyStageState(
			"paused",
			"Recording paused",
			"What you've captured keeps uploading.",
		);
		return;
	}

	const allSegmentsDone =
		status.upload !== undefined &&
		status.upload.totalChunks > 0 &&
		status.upload.completedChunks === status.upload.totalChunks;
	if (allSegmentsDone || targetPercent >= 99.5) {
		setMode("finalizing");
		applyStageState(
			"finalizing",
			"Finishing up",
			"Stitching everything together…",
		);
		return;
	}
	setMode("uploading");
	applyStageState(
		"uploading",
		"Uploading your Cap",
		"We'll take you to it the moment it's ready.",
	);
};

const renderCompleted = (
	status: Extract<RecordingStatus, { phase: "completed" }>,
) => {
	hideErrorActions();
	targetPercent = 100;
	setMode("completed");
	applyStageState("completed", "Your Cap is ready", "Taking you there now…");
	metaElement.hidden = true;
	shareLink.href = status.shareUrl;
	shareLink.hidden = false;
	if (!redirecting) {
		redirecting = true;
		window.setTimeout(() => {
			window.location.replace(status.shareUrl);
		}, REDIRECT_DELAY_MS);
	}
};

const matchingFailedRecordings = async (videoId: string | null) =>
	videoId
		? (await loadFailedRecordings()).filter(
				(entry) => entry.videoId === videoId,
			)
		: [];

const findFailedRecording = async (
	videoId: string | null,
	sessionId?: string,
): Promise<RecoveryMatch> => {
	const matches = (await matchingFailedRecordings(videoId)).filter(
		(entry) => sessionId === undefined || entry.sessionId === sessionId,
	);
	return matches.length > 1 ? "ambiguous" : (matches[0] ?? null);
};

const fileExtensionForMimeType = (mimeType: string) =>
	mimeType.includes("webm") ? "webm" : "mp4";

const applyErrorActions = (entry: RecoveryMatch) => {
	if (entry === "ambiguous") {
		currentErrorSessionId = undefined;
		currentErrorVerificationUrl = undefined;
		retryButton.hidden = true;
		errorActions.hidden = true;
		return;
	}
	currentErrorSessionId = entry?.sessionId;
	currentErrorVerificationUrl = entry
		? recoveryVerificationUrl(entry)
		: undefined;
	retryButton.hidden =
		!entry || Boolean(entry.partial || !entry.userId || !entry.apiOrigin);
	errorActions.hidden = !entry;
};

const RECOVERY_CHOICE_MESSAGE =
	"Choose the recording in Recovered recordings in Settings.";

const renderError = (
	status: ErrorStatus,
	entry?: RecoveryMatch,
	live = false,
) => {
	setMode("error");
	const failureMessage =
		status.message || "Something went wrong while uploading.";
	const message =
		entry === "ambiguous"
			? live
				? `${failureMessage} ${RECOVERY_CHOICE_MESSAGE}`
				: RECOVERY_CHOICE_MESSAGE
			: failureMessage;
	applyStageState(`error:${message}`, "Upload needs attention", message);
	const recordingId = status.videoId ?? urlVideoId ?? recoveryVideoId;
	recoveryVideoId = recordingId;
	metaElement.textContent = recordingId ? `Recording ID: ${recordingId}` : "";
	metaElement.hidden = !recordingId;
	// When the upload finished but the confirmation was lost, the video may
	// still process server-side; the link lets the user verify.
	if (status.shareUrl && (live || entry !== "ambiguous")) {
		shareLink.href = status.shareUrl;
		shareLink.hidden = false;
	} else {
		shareLink.hidden = true;
		shareLink.removeAttribute("href");
	}
	if (!status.recoverable || !recordingId) {
		hideErrorActions();
		return;
	}
	if (currentErrorVideoId !== recordingId) hideErrorActions();
	currentErrorVideoId = recordingId;
	if (entry !== undefined) applyErrorActions(entry);
};

const renderWaiting = () => {
	hideErrorActions();
	shareLink.hidden = true;
	setMode("waiting");
	applyStageState("waiting", "Connecting to your recording", "One moment…");
};

const clearRetryPending = () => {
	retryPendingFreshStatus = false;
	if (retryWatchdog !== null) {
		window.clearTimeout(retryWatchdog);
		retryWatchdog = null;
	}
};

// Suppress the stale pre-retry error until the offscreen recorder publishes
// a fresh status; if none ever arrives, surface a failure rather than
// spinning forever.
const beginRetryPending = () => {
	retryPendingFreshStatus = true;
	if (retryWatchdog !== null) {
		window.clearTimeout(retryWatchdog);
	}
	retryWatchdog = window.setTimeout(() => {
		retryWatchdog = null;
		if (!retryPendingFreshStatus) return;
		retryPendingFreshStatus = false;
		renderRetryFailure(RETRY_SILENT_FAILURE_MESSAGE);
	}, RETRY_STATUS_TIMEOUT_MS);
};

const partialRetryMessage = (verificationUrl?: string) =>
	verificationUrl
		? `${PARTIAL_RETRY_MESSAGE} Open the video to check whether the original upload processed.`
		: PARTIAL_RETRY_MESSAGE;

const retryCopyUnavailable = (message?: string) =>
	message === "The recorded data is no longer available." ||
	message === "This recording is no longer available to retry.";

const renderLiveRecovery = (recovery: NonNullable<typeof liveRecovery>) => {
	const message =
		recovery.retryMessage ??
		(recovery.status.message || "Something went wrong while uploading.");
	const missingLocalCopy =
		recovery.sessionId !== undefined &&
		recovery.match === null &&
		!retryCopyUnavailable(recovery.retryMessage);
	const localMessage = missingLocalCopy
		? `${message} This recording's local copy is no longer available.`
		: message;
	const match = retryCopyUnavailable(recovery.retryMessage)
		? null
		: recovery.match;
	renderError(
		{
			...recovery.status,
			message:
				recovery.ambiguous && match !== "ambiguous"
					? `${localMessage} ${RECOVERY_CHOICE_MESSAGE}`
					: localMessage,
		},
		match,
		true,
	);
};

const renderRetryFailure = (
	message: string,
	previousVerificationUrl?: string,
	previousSessionId?: string,
) => {
	if (message === PARTIAL_RETRY_MESSAGE) {
		// Partial retries are no longer uploadable from this page, but the
		// remaining data is still downloadable in Settings.
		partialRetrySessionId = previousSessionId;
		partialLiveVerificationUrl = liveRecovery?.status.shareUrl;
		liveRecovery = null;
		restoredFromStorage = true;
		restoredRecoveryKey = null;
		recoveryReadPending = true;
		retryButton.hidden = true;
		renderError({
			phase: "error",
			message: partialRetryMessage(
				partialLiveVerificationUrl ?? previousVerificationUrl,
			),
			shareUrl: partialLiveVerificationUrl ?? previousVerificationUrl,
			recoverable: false,
		});
	} else if (liveRecovery) {
		liveRecovery.retryMessage = message;
		recoveryReadPending = true;
		renderLiveRecovery(liveRecovery);
	} else {
		setMode("error");
		applyStageState(`error:${message}`, "Upload needs attention", message);
	}
	syncTabTitle();
};

const renderStatus = (status: RecordingStatus, fromRetry = false) => {
	if (urlVideoId && (!("videoId" in status) || status.videoId !== urlVideoId)) {
		return;
	}
	if (retryPendingFreshStatus) {
		// The stale pre-retry error keeps echoing from session storage and the
		// status polls until the retry publishes its first status; anything
		// non-error is that fresh status.
		if (status.phase === "error") return;
		if (
			status.phase === "recording" ||
			status.phase === "paused" ||
			status.phase === "uploading" ||
			status.phase === "completed"
		) {
			clearRetryPending();
		}
	}
	// A partial retry did not launch a new upload. The previous live error
	// may still be mirrored by the worker; storage now owns its recovery UI.
	if (status.phase === "error" && partialRetrySessionId !== undefined) {
		void restoreStoredFailure();
		return;
	}
	// Live error copy and the verification URL are independent of the local
	// recovery lookup; a retry result still belongs to this attempt.
	if (
		status.phase === "error" &&
		liveRecovery &&
		liveRecovery.status.videoId === status.videoId
	) {
		const previous = liveRecovery.status;
		const changed =
			previous.message !== status.message ||
			previous.shareUrl !== status.shareUrl ||
			Boolean(previous.recoverable) !== Boolean(status.recoverable);
		liveRecovery.status = status;
		if (!status.recoverable) {
			liveRecovery.match = undefined;
			liveRecovery.ambiguous = undefined;
			recoveryLookup += 1;
			recoveryReadPending = false;
		}
		if (changed || fromRetry) renderLiveRecovery(liveRecovery);
		void restoreStoredFailure();
		return;
	}
	restoredFromStorage = false;
	restoredRecoveryKey = null;
	recoveryReadPending = false;
	liveRecovery = null;
	partialRetrySessionId = undefined;
	partialLiveVerificationUrl = undefined;
	recoveryVideoId = null;
	recoveryLookup += 1;
	if (status.phase === "completed") {
		renderCompleted(status);
	} else if (
		status.phase === "recording" ||
		status.phase === "paused" ||
		status.phase === "uploading"
	) {
		renderActiveStatus(status);
	} else if (status.phase === "error") {
		liveRecovery = { status };
		renderLiveRecovery(liveRecovery);
		void restoreStoredFailure();
	} else {
		renderWaiting();
	}
	syncTabTitle();
	ensureFrameLoop();
};

const hasRecoveryContext = () =>
	!redirecting &&
	(mode === "waiting" ||
		(mode === "error" &&
			(restoredFromStorage || liveRecovery?.status.recoverable)));
const canRestoreStoredFailure = () =>
	hasRecoveryContext() && !retrying && !retryPendingFreshStatus;

const restoreStoredFailure = async () => {
	const videoId = urlVideoId ?? recoveryVideoId;
	if (!videoId) return;
	if (!canRestoreStoredFailure()) {
		if (hasRecoveryContext() && (retrying || retryPendingFreshStatus))
			recoveryReadPending = true;
		return;
	}
	const lookup = ++recoveryLookup;
	recoveryReadPending = false;
	let matches: FailedRecording[];
	try {
		matches = await matchingFailedRecordings(videoId);
	} catch {
		if (lookup === recoveryLookup) recoveryReadPending = true;
		return;
	}
	if (lookup !== recoveryLookup) return;
	if (!canRestoreStoredFailure()) {
		if (hasRecoveryContext() && (retrying || retryPendingFreshStatus))
			recoveryReadPending = true;
		return;
	}
	// Resolve the pinned copy and overall ambiguity from the same storage snapshot.
	// Ambiguity disables local actions, but must not hide a partial or removed copy.
	const pinnedSessionId = liveRecovery?.sessionId ?? partialRetrySessionId;
	const ambiguous = matches.length > 1;
	const selected =
		pinnedSessionId !== undefined
			? (matches.find((item) => item.sessionId === pinnedSessionId) ?? null)
			: ambiguous
				? null
				: (matches[0] ?? null);
	const entry: RecoveryMatch =
		ambiguous && (selected || pinnedSessionId === undefined)
			? "ambiguous"
			: selected;

	const partialRetry =
		!retryCopyUnavailable(liveRecovery?.retryMessage) &&
		selected &&
		((selected.partial && selected.message === PARTIAL_RETRY_MESSAGE) ||
			selected.sessionId === partialRetrySessionId);
	if (partialRetry && selected) {
		partialRetrySessionId = selected.sessionId;
		partialLiveVerificationUrl = liveRecovery
			? liveRecovery.status.shareUrl
			: partialLiveVerificationUrl;
		liveRecovery = null;
	} else if (liveRecovery && !restoredFromStorage) {
		if (selected) liveRecovery.sessionId = selected.sessionId;
		liveRecovery.match = entry;
		liveRecovery.ambiguous = ambiguous;
		renderLiveRecovery(liveRecovery);
		return;
	}
	if (!entry && !restoredFromStorage) return;
	if (!selected) partialLiveVerificationUrl = undefined;
	// A live remote verification link does not depend on the choice of
	// local copies; a stored-only link does.
	const shareUrl =
		partialRetry && partialLiveVerificationUrl
			? partialLiveVerificationUrl
			: selected && !ambiguous
				? recoveryVerificationUrl(selected)
				: undefined;
	const key = partialRetry
		? JSON.stringify(["partial", selected?.sessionId, ambiguous, shareUrl])
		: entry === "ambiguous"
			? "ambiguous"
			: entry
				? JSON.stringify([
						entry.sessionId,
						entry.message,
						Boolean(entry.partial),
						Boolean(entry.userId),
						Boolean(entry.apiOrigin),
						shareUrl,
					])
				: ambiguous
					? "missing:ambiguous"
					: "missing";
	if (restoredFromStorage && restoredRecoveryKey === key) return;
	restoredFromStorage = true;
	restoredRecoveryKey = key;
	renderError(
		{
			phase: "error",
			message: partialRetry
				? ambiguous
					? `${partialRetryMessage(shareUrl)} ${RECOVERY_CHOICE_MESSAGE}`
					: partialRetryMessage(shareUrl)
				: entry === "ambiguous"
					? RECOVERY_CHOICE_MESSAGE
					: entry
						? (entry.message ??
							"An interrupted upload is available to recover.")
						: ambiguous
							? `This recording is no longer available to recover. ${RECOVERY_CHOICE_MESSAGE}`
							: "This recording is no longer available to recover.",
			shareUrl,
			recoverable: Boolean(entry) && !partialRetry,
		},
		partialRetry ? null : entry,
	);
	syncTabTitle();
	ensureFrameLoop();
};

const retryUpload = async () => {
	const videoId = currentErrorVideoId;
	if (!videoId || retrying || retryButton.hidden) return;
	const previousVerificationUrl = currentErrorVerificationUrl;
	const previousSessionId = currentErrorSessionId;
	if (liveRecovery) liveRecovery.retryMessage = undefined;
	retrying = true;
	retryButton.disabled = true;
	downloadButton.disabled = true;
	// Reset the displayed progress for the new attempt; the live broadcasts
	// and the session-storage mirror drive the UI from here, exactly as
	// during the original upload.
	targetPercent = 0;
	displayedPercent = 0;
	beginRetryPending();
	try {
		const response = await sendServiceWorkerMessage({
			target: "service-worker",
			type: "retry-upload",
			videoId,
			sessionId: currentErrorSessionId,
		});
		clearRetryPending();
		if (response.ok && response.status) {
			renderStatus(response.status, true);
		} else if (!response.ok && !redirecting && mode === "error") {
			renderRetryFailure(
				response.error,
				previousVerificationUrl,
				previousSessionId,
			);
		}
	} catch {
		// The message channel dies when the service worker restarts mid-retry,
		// but the upload keeps running in the offscreen document and keeps
		// broadcasting. Let those broadcasts (or the watchdog) decide the
		// outcome instead of flashing a false failure. Re-arm the watchdog
		// only while no fresh status has arrived yet.
		if (retryPendingFreshStatus) {
			beginRetryPending();
		}
	} finally {
		retrying = false;
		retryButton.disabled = false;
		downloadButton.disabled = false;
		if (recoveryReadPending) void restoreStoredFailure();
	}
};

const downloadRecording = async () => {
	const videoId = currentErrorVideoId;
	const sessionId = currentErrorSessionId;
	if (!videoId || !sessionId || errorActions.hidden) return;
	downloadButton.disabled = true;
	try {
		const entry = await findFailedRecording(videoId, sessionId);
		if (!entry) throw new Error("The recorded data is no longer available.");
		if (entry === "ambiguous")
			throw new Error(
				"Choose the recording in Recovered recordings in Settings.",
			);
		// The spool lives in the extension-origin IndexedDB, which this page
		// shares with the offscreen recorder.
		const orphan = await recoverRecordingSpoolSession(entry.sessionId);
		if (!orphan || orphan.blob.size === 0) {
			throw new Error("The recorded data is no longer available.");
		}
		const url = URL.createObjectURL(orphan.blob);
		const anchor = document.createElement("a");
		anchor.href = url;
		anchor.download = `cap-recording-${videoId}.${fileExtensionForMimeType(entry.mimeType)}`;
		anchor.click();
		window.setTimeout(() => URL.revokeObjectURL(url), 10_000);
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		detailElement.textContent = message;
		activeStateKey = `error:${message}`;
	} finally {
		downloadButton.disabled = false;
	}
};

enablePrimaryAction();
retryButton.setAttribute("aria-keyshortcuts", "Enter");
retryButton.addEventListener("click", () => void retryUpload());
downloadButton.addEventListener("click", () => void downloadRecording());

const pollStatus = async () => {
	try {
		const response = await sendServiceWorkerMessage({
			target: "service-worker",
			type: "get-recording-status",
		});
		if (response.ok && response.status) {
			consecutivePollFailures = 0;
			renderStatus(response.status);
			return;
		}
		consecutivePollFailures += 1;
	} catch {
		consecutivePollFailures += 1;
	}
	if (consecutivePollFailures >= 10 && mode === "waiting") {
		detailElement.textContent = "Still trying to reach the Cap extension…";
	}
};

chrome.runtime.onMessage.addListener((message) => {
	if (!isRecordingStatusBroadcast(message)) return false;
	if (!redirecting) {
		renderStatus(message.status);
	}
	return false;
});

// The service worker mirrors every status change into session storage, so
// the change events keep this page live without polling round trips.
chrome.storage.onChanged.addListener((changes, areaName) => {
	if (redirecting) return;
	if (
		areaName === "local" &&
		(changes[FAILED_RECORDINGS_KEY] || changes[COMPLETED_SPOOLS_KEY])
	) {
		void restoreStoredFailure();
		return;
	}
	if (areaName !== "session" || !changes[RECORDING_STATE_KEY]) return;
	void loadSharedRecordingState()
		.then((state) => {
			if (state && !redirecting) renderStatus(state.status);
		})
		.catch(() => undefined);
});

// Once the page settles in a terminal state there is nothing to reconcile:
// keep polling only while waiting/active (or while a retry awaits its first
// fresh status). Broadcasts and the session-storage mirror still repaint the
// page, so a settled error tab stops waking the service worker every 2s.
const shouldPoll = () => {
	if (redirecting || mode === "completed") return false;
	if (mode === "error") return retryPendingFreshStatus || retrying;
	return true;
};

renderWaiting();
syncTabTitle();
ensureFrameLoop();
void pollStatus().then(() => {
	if (mode === "waiting" && !recoveryReadPending) void restoreStoredFailure();
});
const retryRecoveryRead = () => {
	if (recoveryReadPending) {
		void restoreStoredFailure();
	}
};
window.setInterval(() => {
	if (shouldPoll()) void pollStatus().then(retryRecoveryRead);
	else retryRecoveryRead();
}, POLL_INTERVAL_MS);
