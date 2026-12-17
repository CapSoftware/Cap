"use client";

import { LogoSpinner } from "@cap/ui";
import type { Video } from "@cap/web-domain";
import { useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import Hls, { type Fragment } from "hls.js";
import { AnimatePresence } from "motion/react";
import dynamic from "next/dynamic";
import Link from "next/link";
import { useRouter } from "next/navigation";
import {
	type ReactNode,
	useCallback,
	useEffect,
	useRef,
	useState,
} from "react";
import { createPortal } from "react-dom";
import { toast } from "sonner";
import { retryVideoProcessing } from "@/actions/video/retry-processing";
import { AppButton } from "@/components/app-ui/button";
import type { ShareCallToAction } from "@/lib/share-call-to-action";
import { CallToActionOverlay } from "./call-to-action/CallToActionOverlay";
import { CAPTION_CUE_CLASS, CAPTION_CUE_LIFT_CLASS } from "./caption-cue";
import { bindCaptionTrackCueText } from "./caption-tracks";
import { scheduleReadyRefresh } from "./deferred-ready-refresh";
import { EarlyUploadOverlay } from "./EarlyUploadOverlay";
import { useEarlyPlayback } from "./early-playback";
import {
	capturePlayback,
	createSourceRefreshBudget,
	displayedMediaTime,
	holdDisplayedTime,
	isMediaLoadError,
	restorePlaybackOnLoad,
	sourceMayHaveExpired,
	streamRefreshDueAt,
	trackPlaybackIntent,
	whenSourceRefreshDue,
} from "./media-source-refresh";
import {
	NOTICE_BUTTON_CLASS,
	PendingLabel,
	PlayerNotice,
	UploadStatusOverlay,
} from "./PlayerStatusOverlays";
import { waitForSegmentPlayback } from "./segment-playback-probe";
import {
	canRetryFailedProcessing,
	getUploadFailureMessage,
	hasUnplayableRecordingSource,
	shouldDeferPlaybackSource,
	shouldReloadPlaybackAfterUploadCompletes,
	type UploadProgress,
} from "./upload-progress";
import { VideoPoster, VideoPreviewGif } from "./VideoPreviewGif";
import { PlaybackStartControls } from "./video/big-play-button";
import {
	MediaPlayer,
	MediaPlayerCaptions,
	MediaPlayerControls,
	MediaPlayerControlsOverlay,
	MediaPlayerError,
	MediaPlayerFullscreen,
	MediaPlayerLoading,
	MediaPlayerPiP,
	MediaPlayerPlay,
	MediaPlayerPlaybackSpeedDial,
	MediaPlayerSeek,
	MediaPlayerSeekBackward,
	MediaPlayerSeekForward,
	MediaPlayerSettings,
	MediaPlayerTime,
	MediaPlayerVideo,
	MediaPlayerVolume,
} from "./video/media-player";

// Mounted only mid-upload; its RPC client drags the Effect runtime along, so
// keeping it behind a dynamic import keeps that chunk off finished videos.
const UploadProgressTracker = dynamic(() => import("./UploadProgressTracker"), {
	ssr: false,
});

// Stable default: `= []` in the destructuring would mint a new array identity
// every render and re-run everything that depends on the prop.
const NO_CAPTIONS: CaptionOption[] = [];

// A recording grows from time zero. Treating it as a sliding live window skips
// the start and rewinds on every reload if audio runs past the last video frame.
class RecordingHls extends Hls {
	override get liveSyncPosition() {
		return null;
	}
}

// Audio and video playlists each number their fragments from zero.
function getFragmentKey(frag: Fragment | undefined) {
	return frag && `${frag.type}:${frag.sn}`;
}

function getLiveProbeSrc(playbackSrc: string) {
	if (typeof window === "undefined") return null;

	const url = new URL(playbackSrc, window.location.origin);
	if (url.searchParams.get("videoType") !== "segments-master") return null;

	url.searchParams.set("videoType", "segments-status");
	return `${url.pathname}${url.search}`;
}

type EnhancedAudioStatus = "PROCESSING" | "COMPLETE" | "ERROR" | "SKIPPED";

interface CaptionOption {
	code: string;
	name: string;
}

interface Props {
	videoSrc: string;
	videoId: Video.VideoId;
	chaptersSrc: string;
	captionsSrc: string;
	videoRef: React.RefObject<HTMLVideoElement | null>;
	mediaPlayerClassName?: string;
	disableCaptions?: boolean;
	captionsInitiallyOff?: boolean;
	autoplay?: boolean;
	muted?: boolean;
	hasActiveUpload?: boolean;
	isLiveSegments?: boolean;
	allowSegmentProbeDuringUpload?: boolean;
	earlyPlayback?: boolean;
	onSourceComplete?: () => void;
	enhancedAudioUrl?: string | null;
	enhancedAudioStatus?: EnhancedAudioStatus | null;
	captionLanguage?: string;
	onCaptionLanguageChange?: (language: string) => void;
	availableCaptions?: CaptionOption[];
	isCaptionLoading?: boolean;
	hasCaptions?: boolean;
	canRetryProcessing?: boolean;
	duration?: number | null;
	defaultPlaybackSpeed?: number;
	previewMode?: "background";
	/** The share page's timeline deck owns scrubbing while visible. */
	externalTimeline?: boolean;
	/**
	 * With `externalTimeline`, the deck row the control bar renders into via a
	 * portal. Context crosses portals, so the bar keeps its player store; the
	 * timeline strip replaces the seek slider, everything else comes along.
	 */
	controlsPortalEl?: HTMLElement | null;
	callToAction?: ShareCallToAction | null;
	disablePreviewGif?: boolean;
	posterUrl?: string | null;
	/** Rendered inside the player root, under the controls, so it follows fullscreen. */
	overlay?: ReactNode;
	onPlaybackUnavailableChange?: (unavailable: boolean) => void;
}

export function HLSVideoPlayer({
	videoSrc,
	videoId,
	chaptersSrc,
	captionsSrc,
	videoRef,
	mediaPlayerClassName,
	autoplay = false,
	muted = false,
	hasActiveUpload,
	isLiveSegments = false,
	allowSegmentProbeDuringUpload = false,
	earlyPlayback = false,
	onSourceComplete,
	disableCaptions,
	captionsInitiallyOff = false,
	enhancedAudioUrl: _enhancedAudioUrl,
	enhancedAudioStatus: _enhancedAudioStatus,
	captionLanguage,
	onCaptionLanguageChange,
	availableCaptions = NO_CAPTIONS,
	isCaptionLoading = false,
	hasCaptions = false,
	canRetryProcessing = false,
	duration: fallbackDuration,
	defaultPlaybackSpeed,
	previewMode,
	externalTimeline = false,
	controlsPortalEl = null,
	callToAction = null,
	disablePreviewGif = false,
	posterUrl = null,
	overlay = null,
	onPlaybackUnavailableChange,
}: Props) {
	const hlsInstance = useRef<Hls | null>(null);
	const [currentCue, setCurrentCue] = useState<string>("");
	const [previewArmed, setPreviewArmed] = useState(false);
	const [posterReleased, setPosterReleased] = useState(false);
	const [toggleCaptions, setToggleCaptions] = useState(!captionsInitiallyOff);
	const [showPlayButton, setShowPlayButton] = useState(false);
	const [videoLoaded, setVideoLoaded] = useState(false);
	const [hlsInitFailed, setHlsInitFailed] = useState(false);
	const [sourceFailure, setSourceFailure] = useState<
		"incomplete" | "unavailable" | null
	>(null);
	const [hasPlayedOnce, setHasPlayedOnce] = useState(false);
	const [earlyPlaylistEnded, setEarlyPlaylistEnded] = useState(false);
	const hasPlayedOnceRef = useRef(false);
	const videoLoadedRef = useRef(false);
	const playbackStartedAtRef = useRef<number | null>(null);
	const reportedReadyRef = useRef(false);
	const [isRetryingProcessing, setIsRetryingProcessing] = useState(false);
	const [sourceVersion, setSourceVersion] = useState(0);
	const [isPlaybackSourceReady, setIsPlaybackSourceReady] = useState(
		!isLiveSegments,
	);
	const [playerDuration, setPlayerDuration] = useState(fallbackDuration ?? 0);
	const queryClient = useQueryClient();
	const router = useRouter();
	const segmentRetryCountRef = useRef(0);
	const hasTriedRouterRefreshRef = useRef(false);
	const isBackgroundPreview = previewMode === "background";
	// Native HLS players end a growing playlist when playback catches up with
	// its last segment, and on ManagedMediaSource alone (iPhone) the final
	// segment was seen to go missing when it ended, so early playback needs
	// hls.js on MediaSource. Everything else waits for the complete recording.
	const isEarlyPlayback =
		earlyPlayback &&
		typeof window !== "undefined" &&
		typeof window.MediaSource !== "undefined" &&
		Hls.isSupported();
	const sourceSrc =
		earlyPlayback && !isEarlyPlayback
			? videoSrc.replace("earlyPlayback=1", "requireComplete=1")
			: videoSrc;
	const playbackSrc =
		sourceVersion === 0
			? sourceSrc
			: sourceSrc.includes("?")
				? `${sourceSrc}&_t=${sourceVersion}`
				: `${sourceSrc}?_t=${sourceVersion}`;
	const reloadPlayback = useCallback(() => {
		setVideoLoaded(false);
		setHlsInitFailed(false);
		setSourceFailure(null);
		setSourceVersion((current) => current + 1);
	}, []);

	useEffect(() => {
		setPlayerDuration(fallbackDuration ?? 0);
	}, [fallbackDuration]);

	useEffect(() => {
		videoLoadedRef.current = videoLoaded;
	}, [videoLoaded]);

	// Mirrors what `useUploadProgress(id, enabled)` returned inline: null when
	// idle, "fetching" from the first enabled render. The hook itself now lives
	// in the lazily-mounted tracker so finished videos skip its Effect chunk.
	const trackUploadProgress = hasActiveUpload || false;
	const [uploadProgressRaw, setUploadProgressRaw] =
		useState<UploadProgress | null>(
			trackUploadProgress ? { status: "fetching" } : null,
		);
	useEffect(() => {
		// Both directions of an enable/disable flip mirror the old inline hook:
		// tracking starting mid-session reads "fetching" immediately (the lazy
		// tracker hasn't mounted yet), and stopping reads null.
		setUploadProgressRaw(trackUploadProgress ? { status: "fetching" } : null);
	}, [trackUploadProgress]);
	const shouldDelayPlaybackSource =
		!allowSegmentProbeDuringUpload &&
		shouldDeferPlaybackSource(uploadProgressRaw);
	const liveProbeSrc = isLiveSegments ? getLiveProbeSrc(playbackSrc) : null;
	const early = useEarlyPlayback({
		enabled: isEarlyPlayback && isPlaybackSourceReady,
		statusUrl: isEarlyPlayback ? liveProbeSrc : null,
		playerComplete: earlyPlaylistEnded,
		videoRef,
	});
	const earlyLength =
		isEarlyPlayback && !earlyPlaylistEnded ? early.recorded : null;

	useEffect(() => {
		if (!isLiveSegments) {
			setIsPlaybackSourceReady(true);
			return;
		}

		if (shouldDelayPlaybackSource || !liveProbeSrc) {
			setIsPlaybackSourceReady(false);
			return;
		}

		const controller = new AbortController();
		setIsPlaybackSourceReady(false);
		setSourceFailure(null);
		void waitForSegmentPlayback({
			url: liveProbeSrc,
			signal: controller.signal,
			onComplete: () => {
				if (!controller.signal.aborted) onSourceComplete?.();
			},
		}).then((result) => {
			if (controller.signal.aborted) return;
			if (result === "ready") setIsPlaybackSourceReady(true);
			else setSourceFailure(result);
		});

		return () => controller.abort();
	}, [
		isLiveSegments,
		liveProbeSrc,
		shouldDelayPlaybackSource,
		onSourceComplete,
	]);

	useEffect(() => {
		const video = videoRef.current;
		if (!video) return;
		playbackStartedAtRef.current ??= performance.now();

		const handleLoadedData = () => {
			setVideoLoaded(true);
			if (isLiveSegments && !isBackgroundPreview && !reportedReadyRef.current) {
				reportedReadyRef.current = true;
				const elapsedMs = Math.round(
					performance.now() -
						(playbackStartedAtRef.current ?? performance.now()),
				);
				const fromRecordingStop =
					new URLSearchParams(window.location.search).get(
						"recordingStopped",
					) === "1";
				void import("@/app/utils/analytics")
					.then(({ trackEvent }) =>
						trackEvent("instant_playback_ready", {
							elapsedMs,
							fromRecordingStop,
							// Time since the page navigation began; the desktop opens
							// the share page right as the recording stops.
							sinceNavigationMs: Math.round(performance.now()),
							earlyPlayback: isEarlyPlayback,
						}),
					)
					.catch(() => {});
			}
			if (!hasPlayedOnceRef.current) {
				setShowPlayButton(true);
			}
		};

		const handlePlay = () => {
			setShowPlayButton(false);
			setHasPlayedOnce(true);
			hasPlayedOnceRef.current = true;
		};

		const handleLoadedMetadata = () => {
			if (Number.isFinite(video.duration) && video.duration > 0) {
				setPlayerDuration(video.duration);
			}
		};

		const handleError = (e: Event) => {
			const error = (e.target as HTMLVideoElement).error;
			if (error) setHlsInitFailed(true);
			console.error("HLSVideoPlayer: Video error detected:", {
				error,
				code: error?.code,
				message: error?.message,
				videoSrc: playbackSrc,
			});
		};

		video.addEventListener("loadeddata", handleLoadedData);
		video.addEventListener("loadedmetadata", handleLoadedMetadata);
		video.addEventListener("canplay", handleLoadedData);
		video.addEventListener("play", handlePlay);
		video.addEventListener("error", handleError);

		if (Number.isFinite(video.duration) && video.duration > 0) {
			setPlayerDuration(video.duration);
		}

		if (video.readyState >= 2) {
			handleLoadedData();
		}

		return () => {
			video.removeEventListener("loadeddata", handleLoadedData);
			video.removeEventListener("loadedmetadata", handleLoadedMetadata);
			video.removeEventListener("canplay", handleLoadedData);
			video.removeEventListener("play", handlePlay);
			video.removeEventListener("error", handleError);
		};
	}, [
		playbackSrc,
		videoRef.current,
		isLiveSegments,
		isBackgroundPreview,
		isEarlyPlayback,
	]);

	useEffect(() => {
		const video = videoRef.current;
		if (!video || !playbackSrc || !isPlaybackSourceReady) return;

		setHlsInitFailed(false);

		if (Hls.isSupported()) {
			const Player =
				isLiveSegments && !isBackgroundPreview ? RecordingHls : Hls;
			const hls = new Player({
				enableWorker: true,
				lowLatencyMode: false,
				backBufferLength: 90,
				startFragPrefetch: true,
				...(isLiveSegments
					? {
							// Safari's ManagedMediaSource freezes after a seek in segment
							// playlists, so they use MediaSource wherever that exists.
							preferManagedMediaSource: false,
							...(isBackgroundPreview
								? { liveSyncDurationCount: 3, liveMaxLatencyDurationCount: 6 }
								: { startPosition: 0 }),
							manifestLoadingRetryDelay: 2000,
							manifestLoadingMaxRetry: 30,
							levelLoadingRetryDelay: 2000,
							levelLoadingMaxRetry: 30,
							fragLoadingRetryDelay: 2000,
							fragLoadingMaxRetry: 30,
						}
					: {}),
			});

			hlsInstance.current = hls;

			hls.loadSource(playbackSrc);
			hls.attachMedia(video);
			if (isLiveSegments) {
				hls.startLoad(0);
			}

			let networkRetryCount = 0;
			let mediaRetryCount = 0;
			const maxNetworkRetries = isLiveSegments ? 30 : 6;
			let reloadedForFragment: string | undefined | null = null;
			let retryTimer: ReturnType<typeof setTimeout> | null = null;
			let releaseHeldTime: (() => void) | null = null;

			hls.on(Hls.Events.ERROR, (event, data) => {
				console.error("HLSVideoPlayer: HLS error:", event, data);
				if (isLiveSegments && data.response?.code === 409) {
					setSourceFailure("incomplete");
					hls.stopLoad();
					video.pause();
					return;
				}

				const isExpiredUrl =
					data.response?.code === 403 || data.response?.code === 410;
				// With a single rendition hls.js has nothing to switch to, so it
				// reports the refused fragment as fatal and stops loading; the
				// playlist reload below starts it again.
				if (
					isExpiredUrl &&
					(data.details === Hls.ErrorDetails.FRAG_LOAD_ERROR ||
						data.details === Hls.ErrorDetails.KEY_LOAD_ERROR) &&
					// S3 also answers 403 for a missing object, so a fragment refused
					// again with fresh URLs has not expired and must not reload forever.
					getFragmentKey(data.frag) !== reloadedForFragment
				) {
					reloadedForFragment = getFragmentKey(data.frag);
					console.log(
						"HLSVideoPlayer: Presigned URL expired, reloading playlist for fresh URLs",
					);
					// Reloading the same URL rebuilds the MediaSource, which resets the
					// element to 0:00, paused, at normal speed. hls.js only rebuilds it
					// once media has been buffered, so with nothing buffered yet the
					// element keeps its position and the shown time is let go at once.
					const { paused, playbackRate } = video;
					const currentTime = displayedMediaTime(video);
					const previousHold = releaseHeldTime;
					releaseHeldTime = holdDisplayedTime(video, currentTime);
					previousHold?.();
					let mediaReattached = false;
					const handleMediaAttaching = () => {
						mediaReattached = true;
					};
					hls.on(Hls.Events.MEDIA_ATTACHING, handleMediaAttaching);
					hls.config.startPosition = currentTime;
					hls.loadSource(playbackSrc);
					hls.off(Hls.Events.MEDIA_ATTACHING, handleMediaAttaching);
					if (!mediaReattached) {
						releaseHeldTime();
						releaseHeldTime = null;
					}
					video.playbackRate = playbackRate;
					if (!paused) void video.play().catch(() => {});
					return;
				}

				if (data.fatal) {
					switch (data.type) {
						case Hls.ErrorTypes.NETWORK_ERROR:
							if (
								isLiveSegments &&
								!hasPlayedOnceRef.current &&
								segmentRetryCountRef.current < 30
							) {
								segmentRetryCountRef.current++;
								if (
									segmentRetryCountRef.current === 3 &&
									!hasTriedRouterRefreshRef.current
								) {
									hasTriedRouterRefreshRef.current = true;
									router.refresh();
								}
								retryTimer = setTimeout(reloadPlayback, 2000);
							} else {
								networkRetryCount++;
								if (networkRetryCount <= maxNetworkRetries) {
									const delay = isLiveSegments ? 2000 : 1000;
									console.log(
										`HLSVideoPlayer: Fatal network error, retrying in ${delay}ms (attempt ${networkRetryCount}/${maxNetworkRetries})`,
									);
									retryTimer = setTimeout(() => hls.startLoad(), delay);
								} else {
									console.log("HLSVideoPlayer: Network retries exhausted");
									setHlsInitFailed(true);
									hls.destroy();
								}
							}
							break;
						case Hls.ErrorTypes.MEDIA_ERROR:
							if (mediaRetryCount++ < 3) hls.recoverMediaError();
							else {
								setHlsInitFailed(true);
								hls.destroy();
							}
							break;
						default:
							console.log("HLSVideoPlayer: Fatal error, cannot recover");
							setHlsInitFailed(true);
							hls.destroy();
							break;
					}
				}
			});

			hls.on(Hls.Events.MANIFEST_LOADED, () => {
				networkRetryCount = 0;
			});

			hls.on(Hls.Events.FRAG_LOADED, (_event, data) => {
				if (getFragmentKey(data.frag) === reloadedForFragment)
					reloadedForFragment = null;
			});

			if (isEarlyPlayback) {
				setEarlyPlaylistEnded(false);
				hls.on(Hls.Events.LEVEL_UPDATED, (_event, data) => {
					if (!data.details.live) setEarlyPlaylistEnded(true);
				});
			}

			return () => {
				if (retryTimer) clearTimeout(retryTimer);
				releaseHeldTime?.();
				if (hlsInstance.current) {
					hlsInstance.current.destroy();
					hlsInstance.current = null;
				}
			};
		} else if (video.canPlayType("application/vnd.apple.mpegurl")) {
			// The native player keeps the signed segment URLs from the playlist it
			// loaded, so one that expired is refused; loading the playlist again
			// signs them afresh.
			const refreshes = createSourceRefreshBudget();
			const intent = trackPlaybackIntent(video);
			let obtainedAt = Date.now();
			let refreshCount = 0;
			let cancelRestore: (() => void) | null = null;
			let stopDueCheck: (() => void) | null = null;
			const reloadPlaylist = () => {
				const previousRestore = cancelRestore;
				cancelRestore = restorePlaybackOnLoad(
					video,
					capturePlayback(video, intent.isPlaying()),
				);
				previousRestore?.();
				obtainedAt = Date.now();
				refreshCount += 1;
				video.src = `${playbackSrc}${playbackSrc.includes("?") ? "&" : "?"}_r=${refreshCount}`;
				armDueCheck();
			};
			const armDueCheck = () => {
				stopDueCheck?.();
				const dueAt = streamRefreshDueAt(obtainedAt);
				stopDueCheck =
					dueAt === null
						? null
						: whenSourceRefreshDue(video, dueAt, () => {
								reloadPlaylist();
								return true;
							});
			};
			const handleNativeLoaded = () => refreshes.markLoaded();
			const handleNativeError = () => {
				if (
					!isMediaLoadError(video.error) ||
					!sourceMayHaveExpired(obtainedAt) ||
					!refreshes.tryStart()
				)
					return;
				setHlsInitFailed(false);
				reloadPlaylist();
			};
			armDueCheck();
			video.addEventListener("loadeddata", handleNativeLoaded);
			video.addEventListener("error", handleNativeError);
			video.src = playbackSrc;
			video.load();
			console.log("HLSVideoPlayer: Using native HLS support");
			return () => {
				cancelRestore?.();
				stopDueCheck?.();
				intent.stop();
				video.removeEventListener("loadeddata", handleNativeLoaded);
				video.removeEventListener("error", handleNativeError);
			};
		} else {
			console.error("HLSVideoPlayer: HLS is not supported in this browser");
			setHlsInitFailed(true);
		}
	}, [
		playbackSrc,
		isLiveSegments,
		isBackgroundPreview,
		isEarlyPlayback,
		isPlaybackSourceReady,
		reloadPlayback,
		router,
		videoRef.current,
	]);

	useEffect(() => {
		const video = videoRef.current;
		if (!video || !captionsSrc) {
			setCurrentCue("");
			return;
		}

		return bindCaptionTrackCueText(video, setCurrentCue);
	}, [captionsSrc, videoRef.current]);

	const sourceIsIncomplete =
		sourceFailure === "incomplete" ||
		(isLiveSegments && hasUnplayableRecordingSource(uploadProgressRaw));
	const isErrorWhileHlsLoading =
		!videoLoaded &&
		!hlsInitFailed &&
		!sourceIsIncomplete &&
		(uploadProgressRaw?.status === "error" ||
			uploadProgressRaw?.status === "failed");
	const uploadProgress =
		(isBackgroundPreview || videoLoaded || isErrorWhileHlsLoading) &&
		!sourceIsIncomplete
			? null
			: uploadProgressRaw;
	const isUploading = uploadProgress?.status === "uploading";
	const isProcessing = uploadProgress?.status === "processing";
	const isGeneratingThumbnail =
		uploadProgress?.status === "generating_thumbnail";
	const isUploadFailed = uploadProgress?.status === "failed";
	const isUploadError = uploadProgress?.status === "error";
	const hasFailedOrError =
		isUploadFailed || isUploadError || sourceFailure !== null || hlsInitFailed;
	const showEarlyUploadOverlay =
		isEarlyPlayback &&
		videoLoaded &&
		!earlyPlaylistEnded &&
		!hasFailedOrError &&
		(early.held !== null || early.atEdge);
	const hasActiveProgress =
		isUploading || isProcessing || isGeneratingThumbnail;
	const canRetryUploadProcessing =
		!sourceIsIncomplete &&
		sourceFailure === null &&
		canRetryFailedProcessing(uploadProgress, canRetryProcessing);
	const uploadFailureMessage = sourceIsIncomplete
		? canRetryProcessing
			? "This recording is missing some video or audio. Reopen Cap on the recording computer to resume the upload."
			: "This recording is missing some video or audio. Ask the owner to reopen Cap and finish the upload."
		: sourceFailure === "unavailable" || hlsInitFailed
			? "This video didn't load. Check your connection and try again."
			: getUploadFailureMessage(uploadProgress, canRetryProcessing);
	useEffect(() => {
		if (!sourceIsIncomplete) return;
		videoRef.current?.pause();
		hlsInstance.current?.stopLoad();
	}, [sourceIsIncomplete, videoRef]);

	const retryProcessing = async () => {
		if (!canRetryUploadProcessing || isRetryingProcessing) {
			return;
		}

		setIsRetryingProcessing(true);

		try {
			const result = await retryVideoProcessing({ videoId });
			await queryClient.invalidateQueries({
				queryKey: ["getUploadProgress", videoId],
			});
			toast.success(
				result.status === "started"
					? "Video processing restarted."
					: "Video is still processing.",
			);
		} catch (error) {
			console.error("Failed to retry video processing", error);
			toast.error("Could not retry video processing.");
		} finally {
			setIsRetryingProcessing(false);
		}
	};

	const prevUploadProgress =
		useRef<typeof uploadProgressRaw>(uploadProgressRaw);
	const pendingReadyRefreshRef = useRef(false);
	const cancelReadyRefreshRef = useRef<(() => void) | null>(null);
	// The belt-and-braces second reload below must survive effect re-runs (its
	// whole point is firing after progress events settle), so it is only ever
	// cancelled on unmount.
	const delayedReloadTimerRef = useRef<ReturnType<typeof setTimeout> | null>(
		null,
	);
	useEffect(
		() => () => {
			cancelReadyRefreshRef.current?.();
			if (delayedReloadTimerRef.current) {
				clearTimeout(delayedReloadTimerRef.current);
			}
		},
		[],
	);
	useEffect(() => {
		if (
			shouldReloadPlaybackAfterUploadCompletes(
				prevUploadProgress.current,
				uploadProgressRaw,
				{ includeFetching: isLiveSegments },
			)
		) {
			if (isLiveSegments && !pendingReadyRefreshRef.current) {
				pendingReadyRefreshRef.current = true;
				cancelReadyRefreshRef.current = scheduleReadyRefresh({
					video: videoRef.current,
					videoId,
					refresh: () => router.refresh(),
				});
			}

			if (!isLiveSegments || !videoLoadedRef.current) {
				reloadPlayback();
				if (delayedReloadTimerRef.current) {
					clearTimeout(delayedReloadTimerRef.current);
				}
				delayedReloadTimerRef.current = setTimeout(reloadPlayback, 1000);
			}
		}
		prevUploadProgress.current = uploadProgressRaw;
	}, [
		isLiveSegments,
		router,
		uploadProgressRaw,
		reloadPlayback,
		videoRef,
		videoId,
	]);

	const showReloadAction =
		(sourceFailure === "unavailable" || hlsInitFailed) && !sourceIsIncomplete;
	// Docked: the control bar renders into the timeline deck, off the video.
	const docked = externalTimeline && controlsPortalEl !== null;

	const playbackUnavailable = hasFailedOrError || hlsInitFailed;
	useEffect(() => {
		onPlaybackUnavailableChange?.(playbackUnavailable);
	}, [playbackUnavailable, onPlaybackUnavailableChange]);
	useEffect(
		() => () => onPlaybackUnavailableChange?.(false),
		[onPlaybackUnavailableChange],
	);

	return (
		<MediaPlayer
			onPointerEnter={(event) => {
				if (
					!disablePreviewGif &&
					!previewArmed &&
					!hasPlayedOnce &&
					!posterUrl &&
					event.pointerType === "mouse" &&
					!window.matchMedia("(prefers-reduced-motion: reduce)").matches
				)
					setPreviewArmed(true);
			}}
			className={clsx(
				mediaPlayerClassName,
				"[&::-webkit-media-text-track-display]:!hidden",
				isBackgroundPreview && "pointer-events-none [&_video]:opacity-70",
			)}
			autoHide
		>
			{trackUploadProgress && (
				<UploadProgressTracker
					videoId={videoId}
					onChange={setUploadProgressRaw}
				/>
			)}
			{hasFailedOrError && (
				<PlayerNotice message={uploadFailureMessage}>
					{showReloadAction && (
						<AppButton onClick={reloadPlayback} className={NOTICE_BUTTON_CLASS}>
							Try again
						</AppButton>
					)}
					{canRetryUploadProcessing && (
						<AppButton
							onClick={retryProcessing}
							disabled={isRetryingProcessing}
							className={NOTICE_BUTTON_CLASS}
						>
							<PendingLabel
								pending={isRetryingProcessing}
								idle={showReloadAction ? "Retry processing" : "Try again"}
								busy="Trying again"
							/>
						</AppButton>
					)}
					{isUploadFailed && canRetryProcessing && !sourceIsIncomplete && (
						<AppButton asChild className={NOTICE_BUTTON_CLASS}>
							<Link href="/dashboard/caps">Go to my Caps</Link>
						</AppButton>
					)}
				</PlayerNotice>
			)}
			<div
				className={clsx(
					"flex absolute inset-0 z-10 justify-center items-center bg-black transition-opacity duration-300",
					videoLoaded || hasActiveProgress || hasFailedOrError
						? "opacity-0 pointer-events-none"
						: "opacity-100",
				)}
			>
				<div className="flex flex-col gap-2 items-center">
					<LogoSpinner className="w-8 h-auto animate-spin sm:w-10" />
				</div>
			</div>
			<AnimatePresence>
				{!videoLoaded && hasActiveProgress && (
					<UploadStatusOverlay
						key="upload-status"
						phase={
							isProcessing
								? "processing"
								: isGeneratingThumbnail
									? "generating_thumbnail"
									: "uploading"
						}
						progress={
							uploadProgress && "progress" in uploadProgress
								? uploadProgress.progress
								: null
						}
					/>
				)}
			</AnimatePresence>
			{posterUrl && !isLiveSegments && !isBackgroundPreview ? (
				<VideoPoster
					src={posterUrl}
					visible={!posterReleased && !hasFailedOrError && !hlsInitFailed}
				/>
			) : disablePreviewGif ? null : (
				<VideoPreviewGif
					videoId={videoId}
					hoverOnly
					preload={
						previewArmed &&
						!hasActiveUpload &&
						!hasPlayedOnce &&
						!hasFailedOrError &&
						!isLiveSegments &&
						!isBackgroundPreview
					}
					visible={
						previewArmed &&
						videoLoaded &&
						!hasPlayedOnce &&
						!hasFailedOrError &&
						!hlsInitFailed &&
						!isLiveSegments &&
						!isBackgroundPreview
					}
				/>
			)}
			<MediaPlayerVideo
				className="size-full min-h-0"
				onPlaying={posterUrl ? () => setPosterReleased(true) : undefined}
				src={undefined} // HLS source is handled by HLS.js
				ref={videoRef}
				onPlay={() => {
					setShowPlayButton(false);
					setHasPlayedOnce(true);
					hasPlayedOnceRef.current = true;
				}}
				playsInline
				autoPlay={autoplay}
				muted={isBackgroundPreview || muted}
				loop={isBackgroundPreview}
				preload="auto"
			>
				{chaptersSrc && <track default kind="chapters" src={chaptersSrc} />}
				{captionsSrc && (
					<track
						key={captionsSrc}
						label={
							availableCaptions.find(
								(caption) => caption.code === captionLanguage,
							)?.name ?? "Original"
						}
						kind="captions"
						srcLang={
							captionLanguage &&
							captionLanguage !== "original" &&
							captionLanguage !== "off"
								? captionLanguage
								: "en"
						}
						src={captionsSrc}
					/>
				)}
			</MediaPlayerVideo>
			{showEarlyUploadOverlay && (
				<EarlyUploadOverlay
					videoRef={videoRef}
					target={early.held}
					ready={early.ready}
					recorded={earlyLength}
					uploadComplete={early.uploadComplete}
					stalled={early.stalled}
				/>
			)}
			<PlaybackStartControls
				visible={
					showPlayButton &&
					videoLoaded &&
					!hasPlayedOnce &&
					!hasActiveProgress &&
					!isBackgroundPreview
				}
				onPlay={() => {
					void videoRef.current?.play().catch(() => undefined);
				}}
			>
				{videoLoaded &&
					!hasActiveProgress &&
					!hasFailedOrError &&
					!hlsInitFailed &&
					!isBackgroundPreview && (
						<MediaPlayerPlaybackSpeedDial
							layout="inline"
							defaultSpeed={defaultPlaybackSpeed}
							fallbackDuration={playerDuration}
							show={showPlayButton && !hasPlayedOnce}
						/>
					)}
			</PlaybackStartControls>
			{currentCue && toggleCaptions && (
				<div
					className={clsx(
						CAPTION_CUE_CLASS,
						docked ? "bottom-3 sm:bottom-6" : CAPTION_CUE_LIFT_CLASS,
					)}
				>
					{currentCue}
				</div>
			)}
			{!showEarlyUploadOverlay && <MediaPlayerLoading />}
			<MediaPlayerError />
			{callToAction &&
				videoLoaded &&
				!hasActiveProgress &&
				!hasFailedOrError &&
				!hlsInitFailed &&
				!isBackgroundPreview && (
					<CallToActionOverlay
						cta={callToAction}
						videoId={videoId}
						controlsDocked={externalTimeline && controlsPortalEl !== null}
					/>
				)}
			{overlay}
			{(() => {
				// Docked: the bar renders into the timeline deck's slot through a
				// portal. Same tree, same store; only where it paints changes. The
				// overrides pin it visible and static (twMerge drops the base
				// absolute/opacity-0/auto-hide classes).
				const controls = (
					<MediaPlayerControls
						// Docked, the bar sits on the timeline card's white row instead
						// of on the video, so it drops its `dark` scope and the controls
						// resolve to dark-on-light off the same gray scale.
						tone={docked ? "light" : "dark"}
						className={clsx(
							docked
								? "relative h-full flex-row items-center gap-2 opacity-100 pointer-events-auto"
								: "flex-col items-start gap-2.5",
							!docked && showPlayButton && !hasPlayedOnce && "max-sm:hidden",
						)}
						isUploadingOrFailed={
							isBackgroundPreview || hasActiveProgress || hasFailedOrError
						}
					>
						{!docked && <MediaPlayerControlsOverlay />}
						{!externalTimeline && (
							<MediaPlayerSeek
								fallbackDuration={playerDuration}
								expectedDuration={earlyLength}
								pendingFrom={earlyLength !== null ? early.ready : null}
								heldSeekTime={isEarlyPlayback ? early.held : null}
							/>
						)}
						<div className="flex gap-2 items-center w-full">
							<div className="flex flex-1 gap-2 items-center min-w-0">
								<MediaPlayerPlay />
								<MediaPlayerSeekBackward className="hidden sm:inline-flex" />
								<MediaPlayerSeekForward className="hidden sm:inline-flex" />
								<MediaPlayerVolume
									expandable
									// Docked, the bar shares a phone-width row with the deck's
									// zoom cluster; volume and PiP are the two controls a phone
									// can live without (hardware rocker, and PiP is barely
									// supported in mobile browsers).
									className={docked ? "max-sm:hidden" : undefined}
									// enhancedAudioEnabled={enhancedAudioEnabled}
									// enhancedAudioMuted={enhancedAudioMuted}
									// setEnhancedAudioMuted={setEnhancedAudioMuted}
								/>
								{(!externalTimeline || docked) && (
									<MediaPlayerTime
										fallbackDuration={playerDuration}
										expectedDuration={earlyLength}
										className="min-w-0"
									/>
								)}
							</div>
							<div className="flex gap-2 items-center">
								{!disableCaptions && (
									<MediaPlayerCaptions
										setToggleCaptions={setToggleCaptions}
										toggleCaptions={toggleCaptions}
									/>
								)}
								{/* <MediaPlayerEnhancedAudio
									enhancedAudioStatus={enhancedAudioStatus}
									enhancedAudioEnabled={enhancedAudioEnabled}
									setEnhancedAudioEnabled={setEnhancedAudioEnabled}
								/> */}
								<MediaPlayerSettings
									// enhancedAudioStatus={enhancedAudioStatus}
									// enhancedAudioEnabled={enhancedAudioEnabled}
									// setEnhancedAudioEnabled={setEnhancedAudioEnabled}
									captionLanguage={captionLanguage}
									onCaptionLanguageChange={onCaptionLanguageChange}
									availableCaptions={availableCaptions}
									isCaptionLoading={isCaptionLoading}
									hasCaptions={hasCaptions}
								/>
								<MediaPlayerPiP className="max-sm:hidden" />
								<MediaPlayerFullscreen />
							</div>
						</div>
					</MediaPlayerControls>
				);
				return docked && controlsPortalEl
					? createPortal(controls, controlsPortalEl)
					: controls;
			})()}
			{/* {enhancedAudioUrl && (
				<>
					<audio
						ref={enhancedAudioRef}
						src={enhancedAudioUrl}
						preload="auto"
						className="hidden"
					>
						<track kind="captions" />
					</audio>
					<EnhancedAudioSync
						enhancedAudioRef={enhancedAudioRef}
						videoRef={videoRef}
						enhancedAudioEnabled={enhancedAudioEnabled}
						enhancedAudioMuted={enhancedAudioMuted}
					/>
				</>
			)} */}
		</MediaPlayer>
	);
}
