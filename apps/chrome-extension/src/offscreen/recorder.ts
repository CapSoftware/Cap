import {
	appendLocalRecordingChunk,
	type ChunkUploadState,
	DEFAULT_API_REQUEST_TIMEOUT_MS,
	DISPLAY_MEDIA_IDEAL,
	deleteRecoveredRecordingSpool,
	describeRecordingCodecs,
	detectRecordingModeFromTrack,
	InstantRecordingUploader,
	initialLocalRecordingState,
	initiateMultipartUpload,
	isUserCancellationError,
	type LocalRecordingState,
	listRecordingSpoolSessions,
	MAX_PENDING_UPLOAD_BYTES,
	MultipartCompletionUncertainError,
	RECORDING_SPOOL_LIVE_MIN_IDLE_MS,
	RecordingSpool,
	recoverRecordingSpoolSession,
	selectRecordingPipeline,
	type VideoId,
} from "@cap/recorder-core";

import {
	createInstantRecording,
	deleteInstantRecording,
	updateUploadProgress,
} from "../shared/api";
import { toCameraDevices, toMicrophoneDevices } from "../shared/devices";
import { isOffscreenRequest } from "../shared/messages";
import {
	loadAuth,
	loadCompletedSpoolIds,
	loadFailedRecordings,
	loadLiveRecordingManifests,
	loadSettings,
	pruneLiveRecordingManifests,
	removeFailedRecording,
	removeLiveRecordingManifest,
	saveFailedRecordings,
	saveLiveRecordingManifest,
	setSpoolCleanupPending,
	upsertFailedRecording,
} from "../shared/storage";
import type {
	ConnectCameraPreviewRequest,
	ExtensionSettings,
	MediaPermissionSnapshot,
	MediaPermissionState,
	MicrophoneProbeResult,
	MicrophoneSettings,
	OffscreenRequest,
	OffscreenResponse,
	RecordingCaptureSource,
	RecordingStatus,
	RecordingStatusBroadcast,
	ServiceWorkerRequest,
	StartRecordingRequest,
	UploadSummary,
	WebcamSettings,
} from "../shared/types";
import {
	DEFAULT_CAMERA_DEVICE_ID,
	DEFAULT_MICROPHONE_DEVICE_ID,
} from "../shared/types";
import {
	toSessionDescriptionInit,
	waitForIceGatheringComplete,
} from "../shared/webrtc";
import { captureDisplayStream } from "./display-capture";

const RECORDING_TIMESLICE_MS = 1000;
const RECORDING_TIMESLICE_GUARD_MS = RECORDING_TIMESLICE_MS * 3;
const DEFAULT_WIDTH = DISPLAY_MEDIA_IDEAL.width;
const DEFAULT_HEIGHT = DISPLAY_MEDIA_IDEAL.height;
const DEFAULT_FPS = DISPLAY_MEDIA_IDEAL.frameRate;
// Upload progress reaches the upload page (and the session-storage mirror)
// through broadcasts; throttle them so chunk-level callbacks do not flood
// every open tab with messages.
const PROGRESS_BROADCAST_INTERVAL_MS = 500;
// Recordings stranded by a crash or abandoned after a failed upload are kept
// recoverable for this long before the spool sweep reclaims the space.
const ORPHAN_SPOOL_MAX_AGE_MS = 14 * 24 * 60 * 60 * 1000;
// Cap on the in-memory continuation kept after a spool write failure. An
// offscreen document cannot page memory out, so an unbounded backup would pin
// the rest of an hour-long session in RAM (risking an OOM that also kills the
// healthy streaming upload). Overflow drops the local copy entirely — a
// truncated backup cannot be retried — while the upload continues untouched.
const MEMORY_BACKUP_MAX_BYTES = 256 * 1024 * 1024;
const UNCERTAIN_COMPLETION_MESSAGE =
	"Upload confirmation was interrupted. Open the video to verify it processed before retrying.";

type ChunkingMode = "manual" | "timeslice";
type RecordingSound = "start-recording" | "stop-recording";

type UploadSession = Awaited<ReturnType<typeof initiateMultipartUpload>>;

type RecordingSession = Pick<StartRecordingRequest, "settings" | "auth"> & {
	streams: MediaStream[];
	microphoneTracks: MediaStreamTrack[];
	recordingStream: MediaStream;
	videoId: VideoId;
	shareUrl: string;
	width: number;
	height: number;
	fps: number;
	subpath: string;
	mimeType: string;
	maxDurationMs: number | null;
	audioContext?: AudioContext;
	playbackAudioContext?: AudioContext;
};

type ActiveRecording = {
	session: RecordingSession;
	recorder: MediaRecorder;
	stopPromise: Promise<void>;
	statusTimer: number | null;
	spool: RecordingSpool;
	upload: ReturnType<typeof createTakeUpload>;
	startedAt: number;
	durationMs: number;
	lastResumedAt: number | null;
	restarting: boolean;
	stopRequested: boolean;
	chunkChain: Promise<void>;
	dataRequestInterval: number | null;
	chunkStartGuard: number | null;
	chunkingMode: ChunkingMode;
	lastChunkAt: number | null;
	recordedBytes: number;
	finalizePromise: Promise<RecordingStatus> | null;
	cleanedUp: boolean;
	// A spool write failure (IndexedDB quota, backpressure) must not end an
	// otherwise healthy session: the local copy degrades to capped memory
	// (mirrors the dashboard recorder's in-memory fallback) while the
	// streaming upload continues untouched.
	spoolFailed: boolean;
	memoryBackup: LocalRecordingState;
};

let activeRecording: ActiveRecording | null = null;
let status: RecordingStatus = { phase: "idle" };
// Set synchronously when a start request is accepted so two near-simultaneous
// starts cannot both pass the activeRecording check (which is only assigned
// after several awaits).
let startInProgress = false;
// Lets a stop request abort a start that is still in the "creating" phase
// (capture picker open, server round-trips pending).
let startCancelRequested = false;
// True only while the pre-roll countdown is running (capture is fully set up
// but no frame has been recorded yet). A stop request during this window is a
// cancellation, not a real recording stop.
let countdownInProgress = false;
// Resolves the in-progress countdown wait early so a cancel takes effect
// immediately instead of after the full countdown elapses.
let countdownResolve: (() => void) | null = null;
// Mirrors startInProgress for retries: a retry upload must not run while a
// recording starts (or vice versa), or its terminal status write would
// clobber the live session's state machine.
let retryInProgress = false;
let lastProgressBroadcastAt = 0;
let cameraPreviewStream: MediaStream | null = null;
let cameraPreviewDeviceId: string | null = null;
let cameraPreviewStreamRequest: {
	deviceId: string | null;
	promise: Promise<MediaStream>;
} | null = null;
let cameraPreviewReleaseTimer: number | null = null;
const cameraPreviewSessions = new Map<string, RTCPeerConnection>();
// A tab hand-off disconnects the old tab's session before the new tab's
// connect arrives. Releasing the camera the instant the session count hits
// zero closes and reopens the physical device on every tab switch — and a
// reopen that lands too soon after the close fails with NotReadableError on
// exclusive-access platforms. Keep the stream warm across that gap instead.
const CAMERA_PREVIEW_RELEASE_GRACE_MS = 2000;
const CAMERA_PREVIEW_PEER_DISCONNECT_GRACE_MS = 5000;
const activeRecordingSounds = new Set<HTMLAudioElement>();

const playRecordingSound = (
	sound: RecordingSound,
	settings: ExtensionSettings,
) => {
	if (!settings.sounds.enabled) return;
	const audio = new Audio(chrome.runtime.getURL(`sounds/${sound}.ogg`));
	const releaseAudio = () => {
		activeRecordingSounds.delete(audio);
	};
	activeRecordingSounds.add(audio);
	audio.addEventListener("ended", releaseAudio, { once: true });
	audio.addEventListener("error", releaseAudio, { once: true });
	void audio.play().catch(releaseAudio);
};

const broadcastStatus = () => {
	chrome.runtime.sendMessage(
		{
			target: "recording-status",
			type: "recording-status-changed",
			status,
		} satisfies RecordingStatusBroadcast,
		() => {
			void chrome.runtime.lastError;
		},
	);
};

const broadcastProgressThrottled = () => {
	const now = Date.now();
	if (now - lastProgressBroadcastAt < PROGRESS_BROADCAST_INTERVAL_MS) return;
	lastProgressBroadcastAt = now;
	broadcastStatus();
};

const summarizeChunks = (chunks: ChunkUploadState[]): UploadSummary => {
	let totalBytes = 0;
	let uploadedBytes = 0;
	let completedChunks = 0;
	let failedChunks = 0;
	for (const chunk of chunks) {
		totalBytes += chunk.sizeBytes;
		uploadedBytes += chunk.uploadedBytes;
		if (chunk.status === "complete") completedChunks += 1;
		if (chunk.status === "error") failedChunks += 1;
	}
	return {
		totalBytes,
		uploadedBytes,
		totalChunks: chunks.length,
		completedChunks,
		failedChunks,
	};
};

const throwIfStartCanceled = () => {
	if (startCancelRequested) {
		throw new DOMException("Recording start was canceled", "AbortError");
	}
};

// Plays the pre-roll countdown on the recorded/active tab and waits for it to
// run its course before the caller starts the MediaRecorder. The animation
// lives in the page overlay; this side only owns the timing, so the recording
// begins the instant the countdown ends and the count never lands in the
// captured frames. A stop request resolves the wait early via
// `countdownResolve` so cancelling does not block for the full duration.
const runStartCountdown = async (request: StartRecordingRequest) => {
	const { enabled, seconds } = request.settings.countdown;
	if (!enabled || seconds <= 0) return;
	const durationMs = seconds * 1000;

	// The offscreen document cannot call chrome.tabs; the service worker relays
	// the countdown to the recorded tab's content overlay. Fire-and-forget: a
	// tab that cannot show the overlay (e.g. a chrome:// page) just leaves the
	// screen blank for the wait, which still keeps the count out of the capture.
	chrome.runtime.sendMessage(
		{
			target: "service-worker",
			type: "show-countdown",
			tabId: request.tabId,
			seconds,
			durationMs,
			endsAt: Date.now() + durationMs,
		} satisfies ServiceWorkerRequest,
		() => {
			void chrome.runtime.lastError;
		},
	);

	countdownInProgress = true;
	try {
		await new Promise<void>((resolve) => {
			const finish = () => {
				window.clearTimeout(timer);
				countdownResolve = null;
				resolve();
			};
			const timer = window.setTimeout(finish, durationMs);
			countdownResolve = finish;
		});
	} finally {
		countdownInProgress = false;
		countdownResolve = null;
	}
};

const stopTracks = (stream: MediaStream) => {
	for (const track of stream.getTracks()) {
		track.stop();
	}
};

const cancelCameraPreviewRelease = () => {
	if (cameraPreviewReleaseTimer !== null) {
		window.clearTimeout(cameraPreviewReleaseTimer);
		cameraPreviewReleaseTimer = null;
	}
};

const stopCameraPreviewStream = () => {
	cancelCameraPreviewRelease();
	if (!cameraPreviewStream) return;
	stopTracks(cameraPreviewStream);
	cameraPreviewStream = null;
	cameraPreviewDeviceId = null;
};

const disconnectCameraPreview = (sessionId: string) => {
	const peer = cameraPreviewSessions.get(sessionId);
	if (!peer) return;
	cameraPreviewSessions.delete(sessionId);
	peer.close();
	if (cameraPreviewSessions.size === 0) {
		cancelCameraPreviewRelease();
		cameraPreviewReleaseTimer = window.setTimeout(() => {
			cameraPreviewReleaseTimer = null;
			if (cameraPreviewSessions.size === 0) {
				stopCameraPreviewStream();
			}
		}, CAMERA_PREVIEW_RELEASE_GRACE_MS);
	}
};

const disconnectCameraPreviewsExcept = (keepSessionId?: string) => {
	for (const sessionId of Array.from(cameraPreviewSessions.keys())) {
		if (sessionId === keepSessionId) continue;
		disconnectCameraPreview(sessionId);
	}
	stopCameraPreviewStream();
};

const disconnectCameraPreviews = () => {
	disconnectCameraPreviewsExcept();
};

const getCameraPreviewStream = async (
	settings: WebcamSettings,
	keepSessionId?: string,
) => {
	const videoTrack = cameraPreviewStream?.getVideoTracks()[0];
	if (
		cameraPreviewStream?.active &&
		videoTrack &&
		videoTrack.readyState === "live" &&
		cameraPreviewDeviceId === settings.deviceId
	) {
		return cameraPreviewStream;
	}

	if (cameraPreviewStreamRequest?.deviceId === settings.deviceId) {
		return cameraPreviewStreamRequest.promise;
	}

	if (cameraPreviewStreamRequest) {
		await cameraPreviewStreamRequest.promise.catch(() => undefined);
	}

	disconnectCameraPreviewsExcept(keepSessionId);
	const promise = getCameraMediaStream(settings).then((stream) => {
		// The camera can take long enough to open that every waiting session
		// may have disconnected (or moved to another device) in the meantime;
		// adopting the stream then would leave the camera lit with no consumer.
		if (
			cameraPreviewStreamRequest?.promise !== promise ||
			cameraPreviewSessions.size === 0
		) {
			stopTracks(stream);
			throw new Error("Camera preview was disconnected while opening.");
		}
		cameraPreviewStream = stream;
		cameraPreviewDeviceId = settings.deviceId;
		return stream;
	});
	cameraPreviewStreamRequest = {
		deviceId: settings.deviceId,
		promise,
	};

	try {
		return await promise;
	} finally {
		if (cameraPreviewStreamRequest?.promise === promise) {
			cameraPreviewStreamRequest = null;
		}
	}
};

const getStreamSize = (stream: MediaStream) => {
	const settings = stream.getVideoTracks()[0]?.getSettings();
	return {
		width: Math.max(1, settings?.width ?? DEFAULT_WIDTH),
		height: Math.max(1, settings?.height ?? DEFAULT_HEIGHT),
		fps: Math.max(1, settings?.frameRate ?? DEFAULT_FPS),
	};
};

const getDisplaySurface = (settings: MediaTrackSettings) => {
	const value = (settings as Partial<{ displaySurface?: unknown }>)
		.displaySurface;
	return typeof value === "string" ? value : null;
};

const getCaptureSource = (
	request: StartRecordingRequest,
	stream: MediaStream,
): RecordingCaptureSource | null => {
	if (request.mode === "camera") return null;
	const track = stream.getVideoTracks()[0] ?? null;
	if (!track) return null;
	const settings = track.getSettings();
	return {
		requestedMode: request.mode,
		detectedMode:
			request.mode === "tab"
				? "tab"
				: detectRecordingModeFromTrack(track, settings),
		displaySurface: getDisplaySurface(settings),
		label: track.label || null,
		tabId: request.tabId,
	};
};

const broadcastCaptureSource = (source: RecordingCaptureSource) => {
	chrome.runtime.sendMessage(
		{
			target: "service-worker",
			type: "recording-capture-source",
			source,
		},
		() => {
			void chrome.runtime.lastError;
		},
	);
};

// A device that another app, the previous tab's preview or the mic probe has
// just released can briefly fail to reopen with NotReadableError (or
// AbortError on Windows), so each constraint gets one delayed retry.
const DEVICE_REOPEN_RETRY_MS = 300;

const isBusyDeviceError = (error: unknown) =>
	error instanceof DOMException &&
	(error.name === "NotReadableError" || error.name === "AbortError");

// Tries each constraint in order. A saved device id goes stale when the
// device is unplugged or Chrome rotates ids, so callers list the exact device
// first and a looser fallback after it. A denied permission fails the same way
// for every constraint, so it ends the search.
const openUserMedia = async (
	constraints: MediaStreamConstraints[],
	isUsable: (stream: MediaStream) => boolean = () => true,
) => {
	let lastError: unknown = null;
	for (const constraint of constraints) {
		for (let attempt = 0; attempt < 2; attempt += 1) {
			try {
				const stream = await navigator.mediaDevices.getUserMedia(constraint);
				if (isUsable(stream)) return stream;
				stopTracks(stream);
				break;
			} catch (error) {
				lastError = error;
				if (error instanceof DOMException && error.name === "NotAllowedError") {
					throw error;
				}
				if (attempt > 0 || !isBusyDeviceError(error)) break;
				await new Promise<void>((resolve) => {
					window.setTimeout(resolve, DEVICE_REOPEN_RETRY_MS);
				});
			}
		}
	}
	throw lastError ?? new Error("Failed to open the capture device");
};

const getCameraMediaStream = (webcam: WebcamSettings) => {
	const constraints: MediaStreamConstraints[] = [];
	if (webcam.deviceId && webcam.deviceId !== DEFAULT_CAMERA_DEVICE_ID) {
		constraints.push({
			video: { deviceId: { exact: webcam.deviceId } },
			audio: false,
		});
		constraints.push({
			video: { deviceId: { ideal: webcam.deviceId } },
			audio: false,
		});
	}
	constraints.push({
		video: true,
		audio: false,
	});

	return openUserMedia(
		constraints,
		(stream) => stream.getVideoTracks()[0]?.readyState === "live",
	);
};

// Without size limits Chrome captures a tab into a screen-sized frame and
// letterboxes the page. Min and max sizes with different aspect ratios let the
// frame follow the tab's shape, capped at what the display modes ask for.
const TAB_CAPTURE_SIZE_LIMITS = {
	minWidth: 2,
	minHeight: 2,
	maxWidth: DISPLAY_MEDIA_IDEAL.width,
	maxHeight: DISPLAY_MEDIA_IDEAL.height,
};

const tabCaptureConstraints = (streamId: string, includeAudio: boolean) =>
	({
		...(includeAudio
			? {
					audio: {
						mandatory: {
							chromeMediaSource: "tab",
							chromeMediaSourceId: streamId,
						},
					},
				}
			: {}),
		video: {
			mandatory: {
				chromeMediaSource: "tab",
				chromeMediaSourceId: streamId,
				...TAB_CAPTURE_SIZE_LIMITS,
			},
		},
	}) as unknown as MediaStreamConstraints;

const getMainStream = async (request: StartRecordingRequest) => {
	if (request.mode === "tab") {
		if (!request.tabStreamId) throw new Error("Tab stream id is missing");
		return navigator.mediaDevices.getUserMedia(
			tabCaptureConstraints(
				request.tabStreamId,
				request.settings.systemAudio.enabled,
			),
		);
	}

	if (request.mode === "camera") {
		return getCameraMediaStream(request.settings.webcam);
	}

	return captureDisplayStream(
		request.mode,
		request.settings.systemAudio.enabled,
		(options) =>
			navigator.mediaDevices.getDisplayMedia(
				options as DisplayMediaStreamOptions,
			),
	);
};

// The selected mic first, then the default one, so an unplugged or renamed
// device records from the default mic instead of silently recording none.
const getMicrophoneConstraints = (
	microphone: MicrophoneSettings,
	processing: boolean,
): MediaStreamConstraints[] => {
	const audio: MediaTrackConstraints = {
		echoCancellation: processing,
		autoGainControl: processing,
		noiseSuppression: processing,
	};
	const fallback = { audio, video: false };
	if (
		microphone.deviceId &&
		microphone.deviceId !== DEFAULT_MICROPHONE_DEVICE_ID
	) {
		return [
			{
				audio: { ...audio, deviceId: { exact: microphone.deviceId } },
				video: false,
			},
			fallback,
		];
	}
	return [fallback];
};

const getMicrophoneStream = async (microphone: MicrophoneSettings) => {
	if (!microphone.enabled) return null;
	try {
		return await openUserMedia(getMicrophoneConstraints(microphone, true));
	} catch {
		return null;
	}
};

// How long a probe listens before declaring the mic silent, and the peak
// amplitude (time-domain, 0..1) that counts as sound. The probe reads the raw
// signal: noise suppression flattens a quiet room to near zero, while a muted
// or dead device delivers digital silence. Any real room tone sits well above
// this threshold (about -100 dBFS). The window covers a freshly opened
// device's leading zeros; a working mic resolves as soon as it delivers audio.
const MIC_PROBE_WINDOW_MS = 1000;
const MIC_PROBE_SAMPLE_INTERVAL_MS = 20;
const MIC_SOUND_MIN_PEAK = 0.00001;

// Opens the selected mic and listens for any signal so the recorder can warn
// before starting. Resolves as soon as sound is heard; only a genuinely silent
// mic waits out the full window. Unlike a popup, the offscreen AudioContext is
// not blocked by the page autoplay policy, so the analyser actually runs.
const probeMicrophone = async (
	microphone: MicrophoneSettings,
): Promise<MicrophoneProbeResult> => {
	if (!microphone.enabled) return { available: false, hasSound: false };

	let stream: MediaStream;
	try {
		stream = await openUserMedia(getMicrophoneConstraints(microphone, false));
	} catch {
		return { available: false, hasSound: false };
	}

	const context = new AudioContext();
	try {
		if (context.state === "suspended") {
			await context.resume().catch(() => undefined);
		}
		const source = context.createMediaStreamSource(stream);
		const analyser = context.createAnalyser();
		analyser.fftSize = 2048;
		source.connect(analyser);
		const buffer = new Float32Array(analyser.fftSize);

		const deadline = performance.now() + MIC_PROBE_WINDOW_MS;
		let peak = 0;
		while (performance.now() < deadline) {
			analyser.getFloatTimeDomainData(buffer);
			for (let i = 0; i < buffer.length; i += 1) {
				const amplitude = Math.abs(buffer[i]);
				if (amplitude > peak) peak = amplitude;
			}
			if (peak >= MIC_SOUND_MIN_PEAK) break;
			await new Promise<void>((resolve) => {
				window.setTimeout(resolve, MIC_PROBE_SAMPLE_INTERVAL_MS);
			});
		}
		return { available: true, hasSound: peak >= MIC_SOUND_MIN_PEAK };
	} catch {
		// If the measurement itself fails, do not block the recording with a
		// false silence warning.
		return { available: true, hasSound: true };
	} finally {
		stopTracks(stream);
		await context.close().catch(() => undefined);
	}
};

// The mix runs in a context with no output device. A context that renders to
// the speakers stops producing samples when that device changes under it
// (AirPods switching to their headset profile mid-recording), and the
// recording then loses its audio while the video keeps going. It also means
// nothing captured here can reach the speakers and feed back into the mic.
const createRecordingAudioContext = () => {
	const options: AudioContextOptions & { sinkId: { type: "none" } } = {
		sinkId: { type: "none" },
	};
	try {
		return new AudioContext(options);
	} catch {
		return new AudioContext();
	}
};

const addAudioTracks = ({
	output,
	streams,
	playbackStream,
}: {
	output: MediaStream;
	streams: MediaStream[];
	playbackStream: MediaStream | null;
}) => {
	const streamsWithAudio = streams.filter(
		(stream) => stream.getAudioTracks().length > 0,
	);
	if (streamsWithAudio.length === 0) return undefined;

	const audioContext = createRecordingAudioContext();
	const destination = audioContext.createMediaStreamDestination();

	for (const stream of streamsWithAudio) {
		audioContext.createMediaStreamSource(stream).connect(destination);
	}

	for (const track of destination.stream.getAudioTracks()) {
		output.addTrack(track);
	}

	// Tab capture mutes the captured tab, so its own audio is played back here
	// for the user to keep hearing it, from a separate context that the
	// recording does not depend on.
	let playbackAudioContext: AudioContext | undefined;
	if (playbackStream && playbackStream.getAudioTracks().length > 0) {
		playbackAudioContext = new AudioContext();
		playbackAudioContext
			.createMediaStreamSource(playbackStream)
			.connect(playbackAudioContext.destination);
	}

	return { audioContext, playbackAudioContext };
};

const updateStatusDuration = () => {
	if (!activeRecording) return;
	const now = Date.now();
	const durationMs = getRecordingDuration(activeRecording, now);
	// Enforce the free-plan cap (the floating bar only displays the
	// countdown); routing through the service worker mirrors a user-initiated
	// stop so the upload page opens as usual.
	if (
		activeRecording.session.maxDurationMs !== null &&
		durationMs >= activeRecording.session.maxDurationMs &&
		!activeRecording.finalizePromise
	) {
		stopRecordingFromTrackEnd();
	}
	if (status.phase === "recording") {
		status = {
			...status,
			durationMs,
			updatedAt: now,
		};
	}
};

const getRecordingDuration = (recording: ActiveRecording, now = Date.now()) =>
	recording.lastResumedAt === null
		? recording.durationMs
		: recording.durationMs + Math.max(0, now - recording.lastResumedAt);

const cleanupActiveRecording = async (recording: ActiveRecording) => {
	if (recording.cleanedUp) return;
	recording.cleanedUp = true;
	stopTakeTimers(recording);
	for (const stream of recording.session.streams) {
		stopTracks(stream);
	}
	stopTracks(recording.session.recordingStream);
	await recording.session.audioContext?.close().catch(() => undefined);
	await recording.session.playbackAudioContext?.close().catch(() => undefined);
};

const retryCompletedSpoolCleanup = async (sessionId: string) => {
	await deleteRecoveredRecordingSpool(sessionId);
	await setSpoolCleanupPending(sessionId, false);
};

const cleanupRecordingSpool = async (
	sessionId: string,
	spool?: RecordingSpool,
) => {
	try {
		if (spool) await spool.dispose();
		else await deleteRecoveredRecordingSpool(sessionId);
	} catch {
		// A successful upload can outlive an IndexedDB outage. Keep its
		// session out of crash recovery until the bytes can be deleted.
		await setSpoolCleanupPending(sessionId, true).catch(() => undefined);
		await retryCompletedSpoolCleanup(sessionId).catch(() => undefined);
	}
	await removeFailedRecording(sessionId).catch(() => undefined);
	await removeLiveRecordingManifest(sessionId).catch(() => undefined);
};

// Reconcile the IndexedDB recording spool with the failed-recording metadata
// whenever this document starts: drop metadata whose bytes are gone, record
// spools stranded by a crash so they stay recoverable from the upload page,
// and reclaim space from abandoned recordings. Works from session metadata
// only — materialising every stranded recording's chunks just to take
// inventory would re-read gigabytes of IndexedDB on each recorder spin-up.
const sweepOrphanedRecordingSpools = async () => {
	try {
		const [sessions, failed, manifests, completed] = await Promise.all([
			listRecordingSpoolSessions(),
			loadFailedRecordings(),
			loadLiveRecordingManifests(),
			loadCompletedSpoolIds(),
		]);
		const now = Date.now();
		const knownSessions = new Set(failed.map((entry) => entry.sessionId));
		const manifestsBySession = new Map(
			manifests.map((manifest) => [manifest.sessionId, manifest]),
		);
		const remainingSessions = new Set<string>();
		let entries = [...failed];

		for (const sessionId of completed) {
			await retryCompletedSpoolCleanup(sessionId).catch(() => undefined);
		}
		for (const orphan of sessions) {
			if (completed.has(orphan.sessionId)) continue;
			if (activeRecording?.spool.sessionId === orphan.sessionId) {
				remainingSessions.add(orphan.sessionId);
				continue;
			}
			if (now - orphan.updatedAt < RECORDING_SPOOL_LIVE_MIN_IDLE_MS) {
				remainingSessions.add(orphan.sessionId);
				continue;
			}

			// Idle sessions that never received a chunk hold no recoverable data.
			if (
				orphan.chunkCount === 0 ||
				now - orphan.updatedAt > ORPHAN_SPOOL_MAX_AGE_MS
			) {
				await deleteRecoveredRecordingSpool(orphan.sessionId).catch(
					() => undefined,
				);
				entries = entries.filter(
					(entry) => entry.sessionId !== orphan.sessionId,
				);
				continue;
			}

			remainingSessions.add(orphan.sessionId);
			if (!knownSessions.has(orphan.sessionId) && orphan.totalBytes > 0) {
				// A crash-stranded session whose live manifest survived keeps its
				// videoId/subpath so the entry stays retryable, not download-only.
				// The duration is a wall-clock estimate (it includes pauses); it
				// only feeds the completion metadata on retry.
				const manifest = manifestsBySession.get(orphan.sessionId);
				entries.push({
					sessionId: orphan.sessionId,
					videoId: manifest?.videoId ?? null,
					shareUrl: manifest?.shareUrl ?? null,
					mimeType: orphan.mimeType,
					subpath: manifest?.subpath ?? null,
					durationMs: manifest
						? Math.max(0, orphan.updatedAt - manifest.startedAt)
						: 0,
					width: manifest?.width ?? null,
					height: manifest?.height ?? null,
					fps: manifest?.fps ?? null,
					totalBytes: orphan.totalBytes,
					createdAt: orphan.updatedAt,
					message: "The recording was interrupted before its upload finished.",
				});
			}
		}

		const { dropped } = await saveFailedRecordings(
			entries.filter((entry) => remainingSessions.has(entry.sessionId)),
		);
		// Entries pushed out by the metadata cap can never be retried; reclaim
		// their spooled bytes instead of leaving them for the 14-day sweep.
		const survivingSessions = new Set(remainingSessions);
		for (const entry of dropped) {
			survivingSessions.delete(entry.sessionId);
			await deleteRecoveredRecordingSpool(entry.sessionId).catch(
				() => undefined,
			);
		}
		await pruneLiveRecordingManifests(survivingSessions).catch(() => undefined);
	} catch {
		// Recovery bookkeeping must never block the recorder from starting.
	}
};

function stopRecorderAfterError(recorder: MediaRecorder) {
	if (recorder.state !== "inactive") {
		recorder.stop();
	}
	window.setTimeout(() => {
		if (activeRecording?.recorder === recorder) {
			void stopRecording();
		}
	}, 0);
}

const requestRecorderData = (recording: ActiveRecording) => {
	if (recording.chunkingMode !== "manual") return;
	if (recording.recorder.state !== "recording") return;
	try {
		recording.recorder.requestData();
	} catch {}
};

const stopManualChunking = (recording: ActiveRecording) => {
	if (recording.dataRequestInterval !== null) {
		window.clearInterval(recording.dataRequestInterval);
		recording.dataRequestInterval = null;
	}
	if (recording.chunkStartGuard !== null) {
		window.clearTimeout(recording.chunkStartGuard);
		recording.chunkStartGuard = null;
	}
};

const beginManualChunking = (recording: ActiveRecording) => {
	recording.chunkingMode = "manual";
	recording.lastChunkAt = null;
	stopManualChunking(recording);
	requestRecorderData(recording);
	recording.dataRequestInterval = window.setInterval(() => {
		requestRecorderData(recording);
	}, RECORDING_TIMESLICE_MS);
};

const scheduleTimesliceGuard = (recording: ActiveRecording) => {
	if (recording.chunkStartGuard !== null) {
		window.clearTimeout(recording.chunkStartGuard);
	}
	recording.chunkStartGuard = window.setTimeout(() => {
		recording.chunkStartGuard = null;
		if (recording.chunkingMode !== "timeslice") return;
		if (recording.lastChunkAt !== null) return;
		beginManualChunking(recording);
	}, RECORDING_TIMESLICE_GUARD_MS);
};

const stopRecordingFromTrackEnd = () => {
	const recording = activeRecording;
	if (!recording || recording.finalizePromise) return;
	recording.stopRequested = true;
	chrome.runtime.sendMessage(
		{ target: "service-worker", type: "stop-recording" },
		() => {
			if (!chrome.runtime.lastError || activeRecording !== recording) return;
			void stopRecording();
		},
	);
};

const stopTakeTimers = (recording: ActiveRecording) => {
	stopManualChunking(recording);
	if (recording.statusTimer !== null) {
		window.clearInterval(recording.statusTimer);
		recording.statusTimer = null;
	}
};

const saveTakeManifest = (session: RecordingSession, spool: RecordingSpool) =>
	saveLiveRecordingManifest({
		sessionId: spool.sessionId,
		videoId: session.videoId,
		shareUrl: session.shareUrl,
		mimeType: session.mimeType,
		subpath: session.subpath,
		width: session.width,
		height: session.height,
		fps: session.fps,
		startedAt: Date.now(),
	}).catch(() => undefined);

const uploadApi = ({
	settings,
	auth,
}: Pick<RecordingSession, "settings" | "auth">) => ({
	baseUrl: settings.apiBaseUrl,
	authToken: auth.authApiKey,
	requestTimeoutMs: DEFAULT_API_REQUEST_TIMEOUT_MS,
});

const openSessionUpload = (session: RecordingSession) =>
	initiateMultipartUpload({
		videoId: session.videoId,
		contentType: session.mimeType,
		subpath: session.subpath,
		api: uploadApi(session),
	});

const createTakeUploader = (
	session: RecordingSession,
	recorder: MediaRecorder,
	uploadSession: UploadSession,
) => {
	const { videoId, settings, auth, mimeType, subpath } = session;
	const ownsTake = () => activeRecording?.recorder === recorder;
	return new InstantRecordingUploader({
		videoId,
		...uploadSession,
		mimeType,
		subpath,
		api: uploadApi(session),
		setUploadStatus: (uploadStatus) => {
			if (!ownsTake()) return;
			if (
				status.phase === "recording" ||
				status.phase === "paused" ||
				status.phase === "uploading"
			) {
				status = { ...status, uploadStatus };
				broadcastProgressThrottled();
			}
		},
		sendProgressUpdate: async (uploaded, total) => {
			if (!ownsTake()) return;
			await updateUploadProgress({ settings, auth, videoId, uploaded, total });
		},
		onChunkStateChange: (nextChunks) => {
			if (!ownsTake()) return;
			if (
				status.phase === "recording" ||
				status.phase === "paused" ||
				status.phase === "uploading"
			) {
				status = { ...status, upload: summarizeChunks(nextChunks) };
				broadcastProgressThrottled();
			}
		},
		onFatalError: (error) => {
			if (!ownsTake()) return;
			status = { phase: "error", message: error.message, videoId };
			broadcastStatus();
			stopRecorderAfterError(recorder);
		},
	});
};

const createTakeUpload = (
	session: RecordingSession,
	recorder: MediaRecorder,
	uploadSession: Promise<UploadSession>,
) => {
	let uploader: InstantRecordingUploader | null = null;
	let error: Error | null = null;
	// Only a restart can produce chunks before the multipart session is ready.
	// Keep the same byte limit as the live uploader and release discarded takes immediately.
	const pending: Blob[] = [];
	const ready = uploadSession.then((upload) => {
		uploader = createTakeUploader(session, recorder, upload);
		let bytes = 0;
		for (const chunk of pending) {
			bytes += chunk.size;
			uploader.handleChunk(chunk, bytes);
		}
		pending.length = 0;
		return uploader;
	});
	void ready.catch((cause: unknown) => {
		pending.length = 0;
		error = cause instanceof Error ? cause : new Error(String(cause));
	});

	return {
		append(chunk: Blob, bytes: number) {
			if (error) return;
			try {
				if (uploader) uploader.handleChunk(chunk, bytes);
				else if (bytes <= MAX_PENDING_UPLOAD_BYTES) pending.push(chunk);
				else throw new Error("Upload could not keep up with recording");
			} catch (cause) {
				error = cause instanceof Error ? cause : new Error(String(cause));
				stopRecorderAfterError(recorder);
			}
		},
		restart() {
			pending.length = 0;
			return ready.then(
				(current) => current.restartSession(),
				() => openSessionUpload(session),
			);
		},
		async finalize(
			options: Parameters<InstantRecordingUploader["finalize"]>[0],
		) {
			const current = await ready;
			if (error) throw error;
			await current.finalize(options);
		},
	};
};

const beginTake = (
	session: RecordingSession,
	spool: RecordingSpool,
	openUpload: () => Promise<UploadSession>,
) => {
	const { recordingStream, mimeType, microphoneTracks } = session;
	const recorder = new MediaRecorder(recordingStream, { mimeType });
	if (
		recordingStream
			.getVideoTracks()
			.some((track) => track.readyState === "ended")
	) {
		throw new DOMException(
			"Recording source ended before recording started",
			"AbortError",
		);
	}
	let chunkingMode: ChunkingMode;
	try {
		recorder.start(RECORDING_TIMESLICE_MS);
		chunkingMode = "timeslice";
	} catch {
		recorder.start();
		chunkingMode = "manual";
	}
	const startedAt = Math.max(Date.now(), (activeRecording?.startedAt ?? 0) + 1);
	const recording: ActiveRecording = {
		session,
		recorder,
		stopPromise: Promise.resolve(),
		statusTimer: null,
		spool,
		upload: createTakeUpload(session, recorder, openUpload()),
		startedAt,
		durationMs: 0,
		lastResumedAt: startedAt,
		restarting: false,
		stopRequested: false,
		chunkChain: Promise.resolve(),
		dataRequestInterval: null,
		chunkStartGuard: null,
		chunkingMode,
		lastChunkAt: null,
		recordedBytes: 0,
		finalizePromise: null,
		cleanedUp: false,
		spoolFailed: false,
		memoryBackup: initialLocalRecordingState(),
	};

	recording.stopPromise = new Promise<void>((resolve, reject) => {
		recorder.onstop = () => resolve();
		recorder.onerror = () => reject(new Error("MediaRecorder failed"));
	});
	// A mid-recording recorder failure must stop the session right away;
	// without this the rejection sits unhandled while the timer keeps
	// ticking over a recorder that no longer produces chunks, and nothing
	// surfaces until the user stops manually.
	recording.stopPromise.catch(() => {
		if (activeRecording !== recording || recording.finalizePromise) return;
		status = {
			phase: "error",
			message: "Recording failed: the recorder stopped unexpectedly",
			videoId: session.videoId,
		};
		broadcastStatus();
		stopRecorderAfterError(recorder);
	});
	recorder.ondataavailable = (event) => {
		if (activeRecording !== recording || event.data.size === 0) return;
		recording.lastChunkAt =
			typeof performance !== "undefined" ? performance.now() : Date.now();
		if (
			recording.chunkingMode === "timeslice" &&
			recording.chunkStartGuard !== null
		) {
			window.clearTimeout(recording.chunkStartGuard);
			recording.chunkStartGuard = null;
		}
		recording.recordedBytes += event.data.size;
		const recordedBytes = recording.recordedBytes;
		recording.chunkChain = recording.chunkChain.then(async () => {
			if (activeRecording !== recording) return;
			if (recording.spoolFailed) {
				appendMemoryBackupChunk(recording, event.data);
				return;
			}
			try {
				await spool.appendChunk(event.data);
			} catch (error) {
				// The local crash-recovery copy degrades to memory; the
				// streaming upload still has every byte, so erroring the whole
				// session here would throw away a healthy recording. The failed
				// chunk is deliberately NOT added to the memory backup: the
				// spool keeps it in its pending buffer and recoverBlob() returns
				// it, so appending it here too would duplicate its bytes
				// mid-file in every recovered blob.
				recording.spoolFailed = true;
				console.warn(
					"Recording spool failed; keeping the local backup in memory",
					error,
				);
			}
		});
		recording.upload.append(event.data, recordedBytes);
	};

	activeRecording = recording;
	if (chunkingMode === "timeslice") scheduleTimesliceGuard(recording);
	else beginManualChunking(recording);
	recording.statusTimer = window.setInterval(updateStatusDuration, 1000);
	status = {
		phase: "recording",
		videoId: session.videoId,
		startedAt,
		durationMs: 0,
		updatedAt: startedAt,
		...(microphoneTracks.length > 0
			? {
					microphone: microphoneTracks.some((track) => track.enabled)
						? "live"
						: "muted",
				}
			: {}),
	};
	return recording;
};

const startRecording = async (request: StartRecordingRequest) => {
	if (activeRecording || startInProgress || retryInProgress) {
		// Thrown before this attempt owns anything, so the cleanup below must
		// never run for it: a duplicate start would otherwise tear down — and
		// delete server-side — the live recording it was rejected to protect.
		throw new Error("Recording is already active");
	}
	startInProgress = true;
	startCancelRequested = false;

	// Everything acquired by THIS attempt. The failure path releases exactly
	// these; module state like activeRecording is only touched when this
	// attempt is the one that set it.
	const ownedStreams: MediaStream[] = [];
	let ownedVideoId: string | null = null;
	let ownedSpool: RecordingSpool | null = null;
	let ownedRecording: ActiveRecording | null = null;
	let ownedAudio: ReturnType<typeof addAudioTracks>;
	let countdownPromise: Promise<void> | null = null;

	try {
		status = {
			phase: "creating",
			capturePending: request.mode !== "tab" && request.mode !== "camera",
		};

		const mainStream = await getMainStream(request);
		status = { phase: "creating" };
		ownedStreams.push(mainStream);
		throwIfStartCanceled();
		const captureSource = getCaptureSource(request, mainStream);
		if (captureSource) {
			broadcastCaptureSource(captureSource);
		}
		countdownPromise = runStartCountdown(request);
		const microphoneStream = await getMicrophoneStream(
			request.settings.microphone,
		);
		if (microphoneStream) {
			ownedStreams.push(microphoneStream);
		}
		throwIfStartCanceled();
		const { width, height, fps } = getStreamSize(mainStream);
		const videoTracks = mainStream.getVideoTracks();
		if (videoTracks.length === 0) {
			throw new Error("No video track was captured");
		}
		const recordingStream = new MediaStream(videoTracks);
		ownedStreams.push(recordingStream);
		const streams = microphoneStream
			? [mainStream, microphoneStream]
			: [mainStream];
		ownedAudio = addAudioTracks({
			output: recordingStream,
			streams,
			playbackStream: request.mode === "tab" ? mainStream : null,
		});
		const hasAudio = recordingStream.getAudioTracks().length > 0;
		const pipeline = selectRecordingPipeline(hasAudio);
		if (!pipeline) throw new Error("No supported recorder format is available");

		const { videoCodec, audioCodec } = describeRecordingCodecs(
			pipeline.mimeType,
			hasAudio,
		);
		const creation = await createInstantRecording({
			settings: request.settings,
			auth: request.auth,
			input: {
				orgId: request.bootstrap.organization.id,
				folderId: undefined,
				resolution: `${width}x${height}`,
				width,
				height,
				videoCodec,
				audioCodec,
				supportsUploadProgress: true,
			},
		});
		ownedVideoId = creation.id;
		throwIfStartCanceled();
		const subpath = `raw-upload.${pipeline.fileExtension}`;
		const plan = request.bootstrap.plan;
		const session: RecordingSession = {
			settings: request.settings,
			auth: request.auth,
			streams,
			microphoneTracks: microphoneStream?.getAudioTracks() ?? [],
			recordingStream,
			videoId: creation.id,
			shareUrl: creation.shareUrl,
			width,
			height,
			fps,
			subpath,
			mimeType: pipeline.mimeType,
			maxDurationMs:
				!plan.isPro && plan.maxRecordingSeconds !== null
					? plan.maxRecordingSeconds * 1000
					: null,
			audioContext: ownedAudio?.audioContext,
			playbackAudioContext: ownedAudio?.playbackAudioContext,
		};
		const uploadSession = await openSessionUpload(session);
		throwIfStartCanceled();
		const spool = await RecordingSpool.create({ mimeType: pipeline.mimeType });
		ownedSpool = spool;
		throwIfStartCanceled();
		await countdownPromise;
		throwIfStartCanceled();
		await saveTakeManifest(session, spool);
		throwIfStartCanceled();
		ownedRecording = beginTake(session, spool, () =>
			Promise.resolve(uploadSession),
		);
		for (const track of videoTracks) {
			track.addEventListener("ended", stopRecordingFromTrackEnd, {
				once: true,
			});
		}
		playRecordingSound("start-recording", request.settings);
		// The service worker that sent start-recording may have been killed
		// while the capture picker was open, which destroys the response
		// channel. The broadcast wakes it (or its replacement) so the badge and
		// the floating recording bar still update.
		broadcastStatus();
		return status;
	} catch (error) {
		chrome.runtime.sendMessage(
			{
				target: "service-worker",
				type: "hide-recording-start-overlays",
			} satisfies ServiceWorkerRequest,
			() => {
				void chrome.runtime.lastError;
			},
		);
		countdownResolve?.();
		await countdownPromise?.catch(() => undefined);
		// Release only what this attempt acquired. No chunk can have been
		// captured yet — chunks only flow once recorder.start() succeeds, after
		// which nothing here throws — so the spool holds no recoverable data.
		for (const stream of ownedStreams) {
			stopTracks(stream);
		}
		if (ownedVideoId) {
			await deleteInstantRecording(
				request.settings,
				request.auth,
				ownedVideoId,
			).catch(() => undefined);
		}
		if (ownedRecording) {
			if (activeRecording === ownedRecording) {
				activeRecording = null;
			}
			await cleanupActiveRecording(ownedRecording);
		} else {
			await ownedAudio?.audioContext.close().catch(() => undefined);
			await ownedAudio?.playbackAudioContext?.close().catch(() => undefined);
		}
		if (ownedSpool) {
			await removeLiveRecordingManifest(ownedSpool.sessionId).catch(
				() => undefined,
			);
			await ownedSpool.dispose().catch(() => undefined);
		}
		if (status.phase === "creating" || ownedRecording) {
			status = isUserCancellationError(error)
				? { phase: "idle" }
				: {
						phase: "error",
						message: error instanceof Error ? error.message : String(error),
					};
		}
		throw error;
	} finally {
		startInProgress = false;
	}
};

const discardTake = async (recording: ActiveRecording) => {
	stopTakeTimers(recording);
	recording.recorder.ondataavailable = null;
	if (recording.recorder.state !== "inactive") recording.recorder.stop();
	recording.memoryBackup = initialLocalRecordingState();
	await recording.chunkChain;
	await cleanupRecordingSpool(recording.spool.sessionId, recording.spool);
};

const restartRecording = async (startedAt: number) => {
	const previous = activeRecording;
	if (
		!previous ||
		previous.startedAt !== startedAt ||
		previous.restarting ||
		previous.stopRequested ||
		previous.finalizePromise ||
		(status.phase !== "recording" && status.phase !== "paused")
	)
		return status;

	previous.restarting = true;
	const { session } = previous;
	let spool: RecordingSpool | null = null;
	try {
		spool = await RecordingSpool.create({ mimeType: session.mimeType });
		await saveTakeManifest(session, spool);
		if (
			activeRecording !== previous ||
			previous.stopRequested ||
			previous.finalizePromise ||
			previous.recorder.state === "inactive" ||
			(status.phase !== "recording" && status.phase !== "paused")
		)
			return status;

		beginTake(session, spool, previous.upload.restart);
		spool = null;
		void discardTake(previous);
		broadcastStatus();
		return status;
	} finally {
		previous.restarting = false;
		if (spool) await cleanupRecordingSpool(spool.sessionId, spool);
	}
};

const appendMemoryBackupChunk = (recording: ActiveRecording, chunk: Blob) => {
	const previous = recording.memoryBackup;
	recording.memoryBackup = appendLocalRecordingChunk(previous, chunk, {
		mode: "capped",
		maxBytes: MEMORY_BACKUP_MAX_BYTES,
	});
	if (recording.memoryBackup.overflowed && !previous.overflowed) {
		console.warn(
			"In-memory recording backup exceeded its cap; dropping the local copy (the streaming upload still has every byte)",
		);
	}
};

const recoverFailedSpool = async (recording: ActiveRecording) => {
	if (recording.memoryBackup.overflowed) return null;
	const spooledBlob = await recording.spool.recoverBlob().catch(() => null);
	const parts = spooledBlob
		? [spooledBlob, ...recording.memoryBackup.chunks]
		: recording.memoryBackup.chunks;
	if (parts.length === 0) return null;
	return new Blob(parts, { type: recording.session.mimeType });
};

// Returns whether the recording bytes are persisted and retryable from the
// upload page.
const rememberFailedRecording = async (
	recording: ActiveRecording,
	error: unknown,
): Promise<boolean> => {
	if (recording.recordedBytes === 0) return false;

	let sessionId = recording.spool.sessionId;
	if (recording.spoolFailed) {
		// The original spool is missing the tail that went to memory; a retry
		// reading it would upload a truncated file. Persist the full recording
		// into a fresh spool once, and if that also fails (quota), drop the
		// partial spool so the entry is never offered as retryable.
		const fullBlob = await recoverFailedSpool(recording).catch(() => null);
		const replacement =
			fullBlob && fullBlob.size >= recording.recordedBytes
				? await RecordingSpool.create({
						mimeType: recording.session.mimeType,
						// One awaited write of the whole blob; the default budget
						// guards live capture and would reject any blob over it.
						maxPendingChunkBytes: fullBlob.size,
					})
						.then(async (spool) => {
							await spool.appendChunk(fullBlob);
							await spool.flush();
							return spool;
						})
						.catch(() => null)
				: null;
		await recording.spool.dispose().catch(() => undefined);
		if (!replacement) return false;
		sessionId = replacement.sessionId;
	}

	const saved = await upsertFailedRecording({
		sessionId,
		videoId: recording.session.videoId,
		shareUrl: recording.session.shareUrl,
		mimeType: recording.session.mimeType,
		subpath: recording.session.subpath,
		durationMs: recording.durationMs,
		width: recording.session.width,
		height: recording.session.height,
		fps: recording.session.fps,
		totalBytes: recording.recordedBytes,
		createdAt: Date.now(),
		message: error instanceof Error ? error.message : String(error),
	}).catch(() => null);
	if (!saved) return false;

	// Entries pushed out by the metadata cap can no longer be retried;
	// reclaim their spooled bytes right away.
	for (const dropped of saved.dropped) {
		await deleteRecoveredRecordingSpool(dropped.sessionId).catch(
			() => undefined,
		);
	}

	return saved.kept.some((entry) => entry.sessionId === sessionId);
};

const finalizeRecording = async (recording: ActiveRecording) => {
	try {
		await recording.stopPromise;
		await cleanupActiveRecording(recording);
		await recording.chunkChain;
		if (recording.recordedBytes === 0) {
			throw new Error("No recording data was captured");
		}
		// Each live chunk carries the cumulative byte count. The uploader
		// checks it against the parts without rereading the entire spool.
		await recording.upload.finalize({
			durationSeconds: Math.max(1, Math.round(recording.durationMs / 1000)),
			width: recording.session.width,
			height: recording.session.height,
			fps: recording.session.fps,
			subpath: recording.session.subpath,
		});
		await cleanupRecordingSpool(recording.spool.sessionId, recording.spool);
		status = {
			phase: "completed",
			videoId: recording.session.videoId,
			shareUrl: recording.session.shareUrl,
		};
		broadcastStatus();
		return status;
	} catch (error) {
		if (error instanceof MultipartCompletionUncertainError) {
			// The parts are uploaded but the completion call never got a
			// definitive answer (it is retried internally first). If it never
			// reached the server the S3 object was never assembled, so the
			// spooled bytes are the only remaining copy — keep them and the
			// failed-recording entry so the user can verify via the share link
			// and then retry or download (mirrors the dashboard recorder).
			const recoverable = await rememberFailedRecording(
				recording,
				new Error(UNCERTAIN_COMPLETION_MESSAGE),
			);
			status = {
				phase: "error",
				message: UNCERTAIN_COMPLETION_MESSAGE,
				videoId: recording.session.videoId,
				shareUrl: recording.session.shareUrl,
				recoverable,
			};
			broadcastStatus();
			return status;
		}
		// Keep the spooled bytes and remember the recording so the upload page
		// can retry the upload or download the file; disposing here would lose
		// the captured data forever.
		const recoverable = await rememberFailedRecording(recording, error);
		status = {
			phase: "error",
			message: error instanceof Error ? error.message : String(error),
			videoId: recording.session.videoId,
			recoverable,
		};
		broadcastStatus();
		return status;
	} finally {
		if (activeRecording === recording) {
			activeRecording = null;
		}
		await cleanupActiveRecording(recording);
	}
};

const getCurrentUploadSnapshot = () =>
	status.phase === "recording" ||
	status.phase === "paused" ||
	status.phase === "uploading"
		? {
				upload: status.upload,
				uploadStatus: status.uploadStatus,
			}
		: {
				upload: undefined,
				uploadStatus: undefined,
			};

async function stopRecording() {
	// A stop during the pre-roll countdown cancels the start before any frame is
	// captured. Resolving the countdown wait lets startRecording's
	// throwIfStartCanceled tear down the half-built session (streams, server
	// recording, spool) instead of finalizing an empty recording.
	if (countdownInProgress) {
		startCancelRequested = true;
		countdownResolve?.();
		return status;
	}

	const recording = activeRecording;
	if (!recording) {
		// A stop while the start sequence is still running (capture picker
		// open, server round-trips pending) aborts that start; the start call
		// itself resolves as a cancellation.
		if (startInProgress) {
			startCancelRequested = true;
		}
		return status;
	}

	stopManualChunking(recording);
	const now = Date.now();
	recording.durationMs = getRecordingDuration(recording, now);
	recording.lastResumedAt = null;

	if (recording.recorder.state !== "inactive") {
		recording.recorder.stop();
	}

	if (status.phase !== "error") {
		const snapshot = getCurrentUploadSnapshot();
		status = {
			phase: "uploading",
			videoId: recording.session.videoId,
			startedAt: recording.startedAt,
			durationMs: recording.durationMs,
			updatedAt: now,
			upload: snapshot.upload,
			uploadStatus: snapshot.uploadStatus,
		};
		broadcastStatus();
		void loadSettings()
			.then((settings) => playRecordingSound("stop-recording", settings))
			.catch(() => undefined);
	}

	if (!recording.finalizePromise) {
		recording.finalizePromise = finalizeRecording(recording);
		void recording.finalizePromise.catch(() => undefined);
	}

	return status;
}

const pauseRecording = () => {
	const recording = activeRecording;
	if (!recording || recording.recorder.state !== "recording") {
		return status;
	}
	const now = Date.now();
	recording.durationMs = getRecordingDuration(recording, now);
	recording.lastResumedAt = null;
	recording.recorder.pause();
	if (status.phase === "recording") {
		status = {
			...status,
			phase: "paused",
			durationMs: recording.durationMs,
			updatedAt: now,
		};
	}
	return status;
};

const resumeRecording = () => {
	const recording = activeRecording;
	if (!recording || recording.recorder.state !== "paused") {
		return status;
	}
	const now = Date.now();
	recording.recorder.resume();
	recording.lastResumedAt = now;
	if (status.phase === "paused") {
		status = {
			...status,
			phase: "recording",
			durationMs: recording.durationMs,
			updatedAt: now,
		};
	}
	return status;
};

// Re-upload a recording whose bytes are still spooled in IndexedDB after a
// failed upload. A fresh multipart session is started for the same video and
// the whole blob is re-sent.
const retryFailedUpload = async (videoId: string): Promise<RecordingStatus> => {
	if (activeRecording || startInProgress || retryInProgress) {
		throw new Error("A recording is already in progress");
	}
	retryInProgress = true;
	try {
		return await runFailedUploadRetry(videoId);
	} finally {
		retryInProgress = false;
	}
};

const runFailedUploadRetry = async (
	videoId: string,
): Promise<RecordingStatus> => {
	const failed = (await loadFailedRecordings()).find(
		(entry) => entry.videoId === videoId,
	);
	if (!failed?.videoId) {
		throw new Error("This recording is no longer available to retry.");
	}

	const orphan = await recoverRecordingSpoolSession(failed.sessionId);
	if (!orphan || orphan.blob.size === 0) {
		await removeFailedRecording(failed.sessionId).catch(() => undefined);
		throw new Error("The recorded data is no longer available.");
	}

	const [settings, auth] = await Promise.all([loadSettings(), loadAuth()]);
	if (!auth) {
		throw new Error("Sign in to Cap to retry this upload.");
	}

	const typedVideoId = failed.videoId as VideoId;
	const shareUrl =
		failed.shareUrl ??
		new URL(`/s/${failed.videoId}`, settings.apiBaseUrl).toString();
	const subpath =
		failed.subpath ??
		`raw-upload.${failed.mimeType.includes("webm") ? "webm" : "mp4"}`;
	const api = uploadApi({ settings, auth });

	status = {
		phase: "uploading",
		videoId: typedVideoId,
		startedAt: failed.createdAt,
		durationMs: failed.durationMs,
		updatedAt: Date.now(),
	};
	broadcastStatus();

	// Defense in depth on top of the retryInProgress lock: status writes only
	// land while this retry's "uploading" status is still the live one, so a
	// path that slips past the lock can never repaint another session.
	const retryOwnsStatus = () =>
		status.phase === "uploading" && status.videoId === typedVideoId;

	const setRetryStatus = (nextStatus: RecordingStatus) => {
		if (!retryOwnsStatus()) return;
		status = nextStatus;
		broadcastStatus();
	};

	try {
		const uploadSession = await initiateMultipartUpload({
			videoId: typedVideoId,
			contentType: failed.mimeType,
			subpath,
			api,
		});
		const uploader = new InstantRecordingUploader({
			videoId: typedVideoId,
			uploadId: uploadSession.uploadId,
			provider: uploadSession.provider,
			mimeType: failed.mimeType,
			subpath,
			api,
			setUploadStatus: (uploadStatus) => {
				if (retryOwnsStatus() && status.phase === "uploading") {
					status = { ...status, uploadStatus };
					broadcastProgressThrottled();
				}
			},
			sendProgressUpdate: (uploaded, total) =>
				updateUploadProgress({
					settings,
					auth,
					videoId: typedVideoId,
					uploaded,
					total,
				}).then(() => undefined),
			onChunkStateChange: (nextChunks) => {
				if (retryOwnsStatus() && status.phase === "uploading") {
					status = { ...status, upload: summarizeChunks(nextChunks) };
					broadcastProgressThrottled();
				}
			},
		});

		await uploader.finalize({
			finalBlob: orphan.blob,
			durationSeconds: Math.max(1, Math.round(failed.durationMs / 1000)),
			width: failed.width ?? undefined,
			height: failed.height ?? undefined,
			fps: failed.fps ?? undefined,
			subpath,
		});
		await cleanupRecordingSpool(failed.sessionId);
		setRetryStatus({
			phase: "completed",
			videoId: typedVideoId,
			shareUrl,
		});
		return status;
	} catch (error) {
		if (error instanceof MultipartCompletionUncertainError) {
			// Keep the spooled bytes and the entry: if the retried completion
			// never reached the server, this is still the only copy. The user
			// can verify via the share link, then retry again or download.
			await upsertFailedRecording({
				...failed,
				message: UNCERTAIN_COMPLETION_MESSAGE,
			}).catch(() => undefined);
			setRetryStatus({
				phase: "error",
				message: UNCERTAIN_COMPLETION_MESSAGE,
				videoId: typedVideoId,
				shareUrl,
				recoverable: true,
			});
			return status;
		}
		setRetryStatus({
			phase: "error",
			message: error instanceof Error ? error.message : String(error),
			videoId: typedVideoId,
			recoverable: true,
		});
		return status;
	}
};

// This document is a top-level extension page, so once the extension origin
// holds the camera/mic grant (the same grant that lets recording getUserMedia
// run here without a prompt) enumerateDevices() returns full labels — unlike
// the recorder panel, which Chrome treats as a cross-origin iframe and strips
// device labels from.
const enumerateMediaDevices = async () => {
	const devices = await navigator.mediaDevices.enumerateDevices();
	return {
		cameras: toCameraDevices(devices),
		microphones: toMicrophoneDevices(devices),
	};
};

// The recorder panel is a cross-origin iframe whose own permission query is
// delegated from the host page, so it cannot tell when Chrome has reset the
// extension's camera/mic grant (which happens automatically after the
// extension goes unused for a while). This top-level page shares the grant
// with the recording pipeline, so its query is the authoritative source.
const queryMediaPermission = async (
	name: PermissionName,
): Promise<MediaPermissionState> => {
	if (!navigator.permissions?.query) return "unknown";
	try {
		const status = await navigator.permissions.query({ name });
		return status.state;
	} catch {
		return "unknown";
	}
};

const queryMediaPermissions = async (): Promise<MediaPermissionSnapshot> => {
	const [camera, microphone] = await Promise.all([
		queryMediaPermission("camera" as PermissionName),
		queryMediaPermission("microphone" as PermissionName),
	]);
	return { camera, microphone };
};

const connectCameraPreview = async (request: ConnectCameraPreviewRequest) => {
	disconnectCameraPreview(request.sessionId);
	const peer = new RTCPeerConnection();
	// Register before the first await: once the previous tab's session
	// disconnects, only a registered successor keeps the shared camera
	// stream from being released mid-connect.
	cameraPreviewSessions.set(request.sessionId, peer);

	try {
		const stream = await getCameraPreviewStream(
			request.settings,
			request.sessionId,
		);
		let disconnectTimer: number | null = null;
		peer.addEventListener("connectionstatechange", () => {
			if (disconnectTimer !== null) {
				window.clearTimeout(disconnectTimer);
				disconnectTimer = null;
			}
			if (
				peer.connectionState === "closed" ||
				peer.connectionState === "failed"
			) {
				disconnectCameraPreview(request.sessionId);
				return;
			}
			// The preview page drives recovery from a transient disconnect with
			// its own shorter grace; this only reaps a peer whose page died
			// without sending disconnect-camera-preview.
			if (peer.connectionState === "disconnected") {
				disconnectTimer = window.setTimeout(() => {
					disconnectTimer = null;
					if (
						peer.connectionState === "disconnected" &&
						cameraPreviewSessions.get(request.sessionId) === peer
					) {
						disconnectCameraPreview(request.sessionId);
					}
				}, CAMERA_PREVIEW_PEER_DISCONNECT_GRACE_MS);
			}
		});

		await peer.setRemoteDescription(request.offer);
		for (const track of stream.getVideoTracks()) {
			peer.addTrack(track, stream);
		}
		await peer.setLocalDescription(await peer.createAnswer());
		await waitForIceGatheringComplete(peer);

		return toSessionDescriptionInit(peer.localDescription);
	} catch (error) {
		disconnectCameraPreview(request.sessionId);
		throw error;
	}
};

const handleRequest = async (
	message: OffscreenRequest,
): Promise<OffscreenResponse> => {
	if (message.type === "start-recording") {
		const nextStatus = await startRecording(message);
		return { ok: true, status: nextStatus };
	}

	if (message.type === "restart-recording") {
		return { ok: true, status: await restartRecording(message.startedAt) };
	}

	if (message.type === "stop-recording") {
		const nextStatus = await stopRecording();
		return { ok: true, status: nextStatus };
	}

	if (message.type === "pause-recording") {
		return { ok: true, status: pauseRecording() };
	}

	if (message.type === "resume-recording") {
		return { ok: true, status: resumeRecording() };
	}

	if (message.type === "connect-camera-preview") {
		return { ok: true, answer: await connectCameraPreview(message) };
	}

	if (message.type === "disconnect-camera-preview") {
		disconnectCameraPreview(message.sessionId);
		return { ok: true, status };
	}

	if (message.type === "disconnect-camera-previews") {
		disconnectCameraPreviews();
		return { ok: true, status };
	}

	if (message.type === "acknowledge-error") {
		if (status.phase === "error") {
			status = { phase: "idle" };
		}
		return { ok: true, status };
	}

	if (message.type === "retry-upload") {
		return { ok: true, status: await retryFailedUpload(message.videoId) };
	}

	if (message.type === "enumerate-devices") {
		const [devices, permissions] = await Promise.all([
			enumerateMediaDevices(),
			queryMediaPermissions(),
		]);
		return { ok: true, devices, permissions };
	}

	if (message.type === "probe-microphone") {
		return { ok: true, micProbe: await probeMicrophone(message.microphone) };
	}

	if (message.type === "toggle-microphone-mute") {
		const recording = activeRecording;
		if (recording && recording.session.microphoneTracks.length > 0) {
			const currentlyMuted =
				(status.phase === "recording" || status.phase === "paused") &&
				status.microphone === "muted";
			const muted = message.muted ?? !currentlyMuted;
			for (const track of recording.session.microphoneTracks) {
				track.enabled = !muted;
			}
			if (status.phase === "recording" || status.phase === "paused") {
				status = { ...status, microphone: muted ? "muted" : "live" };
			}
		}
		return { ok: true, status };
	}

	return { ok: true, status };
};

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
	if (!isOffscreenRequest(message)) return false;

	handleRequest(message)
		.then(sendResponse)
		.catch((error: unknown) => {
			// Failure cleanup is owned by each handler (startRecording releases
			// exactly the resources its own attempt acquired); this layer only
			// formats the rejection. Tearing anything down here would let an
			// unrelated failed message — a duplicate start rejected by the
			// already-active guard, a camera-preview error — destroy a live
			// recording's streams or delete its video server-side.
			sendResponse({
				ok: false,
				error: error instanceof Error ? error.message : String(error),
				canceled: isUserCancellationError(error),
			} satisfies OffscreenResponse);
		});

	return true;
});

void sweepOrphanedRecordingSpools();

// After the first recording this document would otherwise live for the rest
// of the browser session, fielding a status round trip on every tab switch.
// Close it once nothing here is live — the service worker recreates it on
// demand and serves its own status mirror while it is gone. Error statuses
// keep the document open so the upload page's retry context stays live.
const IDLE_CLOSE_CHECK_INTERVAL_MS = 60 * 1000;

const canCloseIdleDocument = () =>
	!activeRecording &&
	!startInProgress &&
	!retryInProgress &&
	cameraPreviewSessions.size === 0 &&
	cameraPreviewStream === null &&
	activeRecordingSounds.size === 0 &&
	(status.phase === "idle" || status.phase === "completed");

window.setInterval(() => {
	if (canCloseIdleDocument()) {
		window.close();
	}
}, IDLE_CLOSE_CHECK_INTERVAL_MS);
