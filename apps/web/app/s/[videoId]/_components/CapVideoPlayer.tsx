"use client";

import { LogoSpinner } from "@cap/ui";
import { calculateStrokeDashoffset, getProgressCircleConfig } from "@cap/utils";
import type { Video } from "@cap/web-domain";
import { faPlay } from "@fortawesome/free-solid-svg-icons/faPlay";
import { skipToken, useQuery, useQueryClient } from "@tanstack/react-query";
import clsx from "clsx";
import { AlertTriangleIcon, InfoIcon } from "lucide-react";
import { AnimatePresence } from "motion/react";
import * as motion from "motion/react-m";
import dynamic from "next/dynamic";
import {
	useCallback,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { createPortal } from "react-dom";
import { retryVideoProcessing } from "@/actions/video/retry-processing";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import { toast } from "@/components/lazy-toast";
import { normalizePlaybackSpeed, startAtSpeed } from "@/lib/playback-speed";
import type { ShareCallToAction } from "@/lib/share-call-to-action";
import { untilLoaded } from "@/lib/until-loaded";
import CommentStamp from "./CommentStamp";
import { bindCaptionTrackCueText } from "./caption-tracks";
import { resolveInitialPlaybackUrl } from "./initial-playback-url";
import { EnteringDiv, entering, PLAY_BUTTON_ENTRANCE } from "./MotionFeatures";
import {
	capturePlayback,
	createSourceRefreshBudget,
	holdDisplayedTime,
	isMediaLoadError,
	isSignedMediaUrl,
	type PlaybackSnapshot,
	signedUrlRefreshDueAt,
	sourceMayHaveExpired,
	trackPlaybackIntent,
	whenSourceRefreshDue,
} from "./media-source-refresh";
import {
	createLevelPatchedMp4ObjectUrl,
	isIosSafari,
	probeAvcFromUrl,
	shouldPatchAvcLevelForIos,
} from "./mp4-level-patch";
import {
	type ResolvedPlaybackSource,
	resolvePlaybackSource,
	shouldFallbackToRawPlaybackSource,
} from "./playback-source";
import { replayMissedMediaEvents } from "./replay-missed-media-events";
import {
	canRetryFailedProcessing,
	getUploadFailureMessage,
	shouldDeferPlaybackSource,
	shouldReloadPlaybackAfterUploadCompletes,
	type UploadProgress,
} from "./upload-progress";
import { VideoPoster, VideoPreviewGif } from "./VideoPreviewGif";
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
	MediaPlayerVolumeIndicator,
} from "./video/media-player";
import { Tooltip, TooltipContent, TooltipTrigger } from "./video/tooltip";
import {
	captureVideoFrameDataUrl,
	shouldCaptureLiveThumbnail,
} from "./video-frame-thumbnail";

// Mounted only mid-upload; its RPC client drags the Effect runtime along, so
// keeping it behind a dynamic import keeps that chunk off finished videos.
const UploadProgressTracker = dynamic(() => import("./UploadProgressTracker"), {
	ssr: false,
});
// Only for videos that have a call to action; the player works without it.
const loadCallToAction = () => import("./call-to-action/CallToActionOverlay");
const CallToActionOverlay = dynamic(
	() => untilLoaded(loadCallToAction).then((m) => m.CallToActionOverlay),
	{ ssr: false },
);

const { circumference } = getProgressCircleConfig();

// Stable defaults: a `= []` in the destructuring mints a new array identity
// every render, which re-runs every hook/memo that lists the prop as a dep.
const NO_COMMENTS: NonNullable<Props["comments"]> = [];
const NO_CAPTIONS: CaptionOption[] = [];

function getProgressStatusText(
	status: "uploading" | "processing" | "generating_thumbnail",
) {
	switch (status) {
		case "processing":
			return "Processing";
		case "generating_thumbnail":
			return "Finishing up";
		default:
			return "Uploading";
	}
}

type EnhancedAudioStatus = "PROCESSING" | "COMPLETE" | "ERROR" | "SKIPPED";

interface CaptionOption {
	code: string;
	name: string;
}

interface Props {
	videoSrc: string;
	initialPlaybackUrl?: Promise<string | null>;
	// The same signed MP4 URL, resolved on the server so the <video> is in the
	// HTML and loads before hydration. Only set for Cap's own CDN.
	serverPlaybackUrl?: string | null;
	rawFallbackSrc?: string;
	videoId: Video.VideoId;
	chaptersSrc: string;
	captionsSrc: string;
	disableCaptions?: boolean;
	captionsInitiallyOff?: boolean;
	videoRef: React.RefObject<HTMLVideoElement | null>;
	mediaPlayerClassName?: string;
	autoplay?: boolean;
	muted?: boolean;
	enableCrossOrigin?: boolean;
	hasActiveUpload: boolean | undefined;
	blockPlaybackDuringProcessing?: boolean;
	disableCommentStamps?: boolean;
	disableReactionStamps?: boolean;
	disablePreviewGif?: boolean;
	disablePlaybackSpeedDial?: boolean;
	/** The share page's timeline deck owns scrubbing while visible. */
	externalTimeline?: boolean;
	/**
	 * With `externalTimeline`, the deck row the control bar renders into via a
	 * portal. Context crosses portals, so the bar keeps its player store; the
	 * timeline strip replaces the seek slider, everything else comes along.
	 */
	controlsPortalEl?: HTMLElement | null;
	comments?: Array<{
		id: string;
		timestamp: number | null;
		type: "text" | "emoji";
		content: string;
		authorName?: string | null;
	}>;
	onSeek?: (time: number) => void;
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
	showPlaybackStatusBadge?: boolean;
	showFloatingVolumeControl?: boolean;
	onUploadComplete?: () => void;
	callToAction?: ShareCallToAction | null;
	posterUrl?: string | null;
}

const FRAME_COVER_LEAD_MS = 100;

type HeldTimeRef = { current: (() => void) | null };

function replaceHeldTime(
	ref: HeldTimeRef,
	video: HTMLVideoElement,
	time: number,
) {
	const previous = ref.current;
	ref.current = holdDisplayedTime(video, time);
	previous?.();
}

function releaseHeldTime(ref: HeldTimeRef) {
	const release = ref.current;
	ref.current = null;
	release?.();
}

export function CapVideoPlayer({
	videoSrc,
	initialPlaybackUrl,
	serverPlaybackUrl = null,
	rawFallbackSrc,
	videoId,
	chaptersSrc,
	captionsSrc,
	disableCaptions,
	captionsInitiallyOff = false,
	videoRef,
	mediaPlayerClassName,
	autoplay = false,
	muted = false,
	enableCrossOrigin = false,
	hasActiveUpload,
	blockPlaybackDuringProcessing = false,
	comments = NO_COMMENTS,
	disableCommentStamps = false,
	disableReactionStamps = false,
	disablePreviewGif = false,
	disablePlaybackSpeedDial = false,
	externalTimeline = false,
	controlsPortalEl = null,
	onSeek,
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
	showPlaybackStatusBadge = false,
	showFloatingVolumeControl = false,
	onUploadComplete,
	callToAction = null,
	posterUrl = null,
}: Props) {
	const [currentCue, setCurrentCue] = useState<string>("");
	const [controlsVisible, setControlsVisible] = useState(false);
	const [mainControlsVisible, setMainControlsVisible] = useState(false);
	const [toggleCaptions, setToggleCaptions] = useState(!captionsInitiallyOff);
	const [showPlayButton, setShowPlayButton] = useState(false);
	const [videoLoaded, setVideoLoaded] = useState(false);
	const [hasPlayedOnce, setHasPlayedOnce] = useState(false);
	const [isMobile, setIsMobile] = useState(false);
	const [hasError, setHasError] = useState(false);
	const [
		isRefreshingInitialPlaybackSource,
		setIsRefreshingInitialPlaybackSource,
	] = useState(false);
	const [isRetryingProcessing, setIsRetryingProcessing] = useState(false);
	const [playerDuration, setPlayerDuration] = useState(fallbackDuration ?? 0);
	const [preferredSource, setPreferredSource] = useState<"mp4" | "raw">("mp4");
	const [hasTriedRawFallback, setHasTriedRawFallback] = useState(false);
	const [iosLevelPatchedUrl, setIosLevelPatchedUrl] = useState<string | null>(
		null,
	);
	const queryClient = useQueryClient();
	// A server-rendered source has already used the initial URL, so a refetch
	// after a media error goes straight to the playlist route and raw fallback.
	const initialPlaybackUrlUsed = useRef<Promise<string | null> | undefined>(
		serverPlaybackUrl ? initialPlaybackUrl : undefined,
	);
	const hasRetriedInitialPlaybackSource = useRef(false);
	const initialPlaybackSourceRetryPending = useRef(false);
	const playbackToRestore = useRef<
		(PlaybackSnapshot & { sourceUrl: string; loadStarted?: true }) | null
	>(null);
	const signedSourceRefreshes = useRef(createSourceRefreshBudget());
	const sourceObtainedAt = useRef(Date.now());
	const heldTime = useRef<(() => void) | null>(null);

	useEffect(() => {
		const checkMobile = () => {
			setIsMobile(window.innerWidth < 640);
		};

		checkMobile();
		window.addEventListener("resize", checkMobile);

		return () => window.removeEventListener("resize", checkMobile);
	}, []);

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
	const uploadProgress = blockPlaybackDuringProcessing
		? uploadProgressRaw
		: videoLoaded
			? null
			: uploadProgressRaw;
	const isUploading = uploadProgress?.status === "uploading";
	const isProcessing = uploadProgress?.status === "processing";
	const isGeneratingThumbnail =
		uploadProgress?.status === "generating_thumbnail";
	const hasActiveProgress =
		isUploading || isProcessing || isGeneratingThumbnail;
	const shouldDeferResolvedSource = shouldDeferPlaybackSource(uploadProgress);

	const resolvedSrc = useQuery<ResolvedPlaybackSource | null>({
		queryKey: [
			"resolvedSrc",
			videoSrc,
			rawFallbackSrc,
			enableCrossOrigin,
			preferredSource,
		],
		queryFn: shouldDeferResolvedSource
			? skipToken
			: async () => {
					const useInitialUrl =
						preferredSource === "mp4" &&
						initialPlaybackUrl !== initialPlaybackUrlUsed.current;
					if (useInitialUrl)
						initialPlaybackUrlUsed.current = initialPlaybackUrl;
					return resolvePlaybackSource({
						videoSrc,
						initialUrl: useInitialUrl
							? await resolveInitialPlaybackUrl(initialPlaybackUrl)
							: undefined,
						rawFallbackSrc,
						enableCrossOrigin,
						preferredSource,
					});
				},
		initialData:
			serverPlaybackUrl && preferredSource === "mp4"
				? {
						url: serverPlaybackUrl,
						type: "mp4",
						supportsCrossOrigin: enableCrossOrigin,
						fromInitialUrl: true,
						fromServer: true,
					}
				: undefined,
		refetchOnWindowFocus: false,
		staleTime: Number.POSITIVE_INFINITY,
		retry: false,
	});

	useEffect(() => {
		void videoSrc;
		void rawFallbackSrc;
		setVideoLoaded(false);
		setHasError(false);
		setShowPlayButton(false);
		setPreferredSource("mp4");
		setHasTriedRawFallback(false);
		hasRetriedInitialPlaybackSource.current = false;
		initialPlaybackSourceRetryPending.current = false;
		playbackToRestore.current = null;
		releaseHeldTime(heldTime);
		signedSourceRefreshes.current = createSourceRefreshBudget();
		setIsRefreshingInitialPlaybackSource(false);
	}, [videoSrc, rawFallbackSrc]);

	useEffect(() => {
		const resolvedUrl = resolvedSrc.data?.url;
		const resolvedType = resolvedSrc.data?.type;
		sourceObtainedAt.current = Date.now();

		setIosLevelPatchedUrl((previous) => {
			if (previous) URL.revokeObjectURL(previous);
			return null;
		});

		if (!resolvedUrl || resolvedType !== "mp4") {
			return;
		}

		if (
			typeof window === "undefined" ||
			!isIosSafari(window.navigator?.userAgent)
		) {
			return;
		}

		const controller = new AbortController();
		let cancelled = false;
		let createdUrl: string | null = null;

		(async () => {
			const probe = await probeAvcFromUrl(resolvedUrl, {
				signal: controller.signal,
			});

			if (cancelled) return;
			if (!shouldPatchAvcLevelForIos(probe)) return;

			const patched = await createLevelPatchedMp4ObjectUrl(resolvedUrl, {
				signal: controller.signal,
			});

			if (cancelled || !patched) {
				if (patched) URL.revokeObjectURL(patched.objectUrl);
				return;
			}

			if (!patched.patched) {
				URL.revokeObjectURL(patched.objectUrl);
				return;
			}

			createdUrl = patched.objectUrl;
			setIosLevelPatchedUrl(patched.objectUrl);
		})();

		return () => {
			cancelled = true;
			controller.abort();
			if (createdUrl) URL.revokeObjectURL(createdUrl);
		};
	}, [resolvedSrc.data?.url, resolvedSrc.data?.type]);

	const currentSourceUrl = resolvedSrc.data?.url;
	const currentSourceType = resolvedSrc.data?.type;
	useEffect(() => {
		const video = videoRef.current;
		if (
			!video ||
			!currentSourceUrl ||
			!currentSourceType ||
			iosLevelPatchedUrl ||
			!isSignedMediaUrl(currentSourceUrl)
		)
			return;
		const dueAt = signedUrlRefreshDueAt(currentSourceUrl);
		if (dueAt === null) return;
		const intent = trackPlaybackIntent(video);
		const stopDueCheck = whenSourceRefreshDue(video, dueAt, async () => {
			if (initialPlaybackSourceRetryPending.current) return false;
			const fresh = await resolvePlaybackSource({
				videoSrc,
				rawFallbackSrc,
				enableCrossOrigin,
				preferredSource,
			});
			if (
				!fresh ||
				fresh.type !== currentSourceType ||
				fresh.url === currentSourceUrl ||
				videoRef.current !== video ||
				initialPlaybackSourceRetryPending.current ||
				playbackToRestore.current
			)
				return false;
			// Safari can take a frame or two to show a newly drawn canvas, so the
			// still goes up before the source is swapped out from under it.
			replaceHeldTime(heldTime, video, video.currentTime);
			const coverHold = heldTime.current;
			await new Promise((resolve) => setTimeout(resolve, FRAME_COVER_LEAD_MS));
			if (
				videoRef.current !== video ||
				initialPlaybackSourceRetryPending.current
			) {
				if (heldTime.current === coverHold) releaseHeldTime(heldTime);
				return false;
			}
			replaceHeldTime(heldTime, video, video.currentTime);
			const snapshot = capturePlayback(video, intent.isPlaying());
			playbackToRestore.current = { ...snapshot, sourceUrl: currentSourceUrl };
			if (!snapshot.wasPlaying) video.autoplay = false;
			setIsRefreshingInitialPlaybackSource(true);
			queryClient.setQueryData(
				[
					"resolvedSrc",
					videoSrc,
					rawFallbackSrc,
					enableCrossOrigin,
					preferredSource,
				],
				fresh,
			);
			return true;
		});
		return () => {
			stopDueCheck();
			intent.stop();
		};
	}, [
		currentSourceType,
		currentSourceUrl,
		enableCrossOrigin,
		iosLevelPatchedUrl,
		preferredSource,
		queryClient,
		rawFallbackSrc,
		videoRef,
		videoSrc,
	]);

	useEffect(() => {
		return () => {
			releaseHeldTime(heldTime);
			setIosLevelPatchedUrl((previous) => {
				if (previous) URL.revokeObjectURL(previous);
				return null;
			});
		};
	}, []);

	// Track video duration for comment markers
	useEffect(() => {
		setPlayerDuration(fallbackDuration ?? 0);
	}, [fallbackDuration]);

	useEffect(() => {
		const video = videoRef.current;
		if (!video) return;

		const handleLoadedMetadata = () => {
			if (Number.isFinite(video.duration) && video.duration > 0) {
				setPlayerDuration(video.duration);
			}
		};

		if (Number.isFinite(video.duration) && video.duration > 0) {
			setPlayerDuration(video.duration);
		}

		video.addEventListener("loadedmetadata", handleLoadedMetadata);

		return () => {
			video.removeEventListener("loadedmetadata", handleLoadedMetadata);
		};
	}, [videoRef]);

	// Track when all data is ready for comment markers
	const [markersReady, setMarkersReady] = useState(false);
	const [hoveredComment, setHoveredComment] = useState<string | null>(null);

	// Memoize hover handlers to prevent render loops
	const handleMouseEnter = useCallback((commentId: string) => {
		setHoveredComment(commentId);
	}, []);

	const handleMouseLeave = useCallback(() => {
		setHoveredComment(null);
	}, []);

	useEffect(() => {
		// Only show markers when we have duration, comments, and video element
		if (playerDuration > 0 && comments.length > 0 && videoRef.current) {
			setMarkersReady(true);
		}
	}, [playerDuration, comments.length, videoRef.current]);

	useEffect(() => {
		if (resolvedSrc.data) {
			setHasError(false);
			return;
		}

		if (uploadProgress || resolvedSrc.isPending) {
			setHasError(false);
			return;
		}

		if (resolvedSrc.isSuccess) {
			setHasError(true);
		}
	}, [
		resolvedSrc.data,
		resolvedSrc.isPending,
		resolvedSrc.isSuccess,
		uploadProgress,
	]);

	useEffect(() => {
		if (!captionsSrc) {
			setCurrentCue("");
		}
	}, [captionsSrc]);

	useEffect(() => {
		const video = videoRef.current;
		if (!video || resolvedSrc.isPending) return;

		const handleLoadedData = () => {
			if (resolvedSrc.data?.url !== playbackToRestore.current?.sourceUrl) {
				signedSourceRefreshes.current.markLoaded();
			}
			if (isRefreshingInitialPlaybackSource) {
				const restore = playbackToRestore.current;
				if (
					restore &&
					resolvedSrc.data?.url !== restore.sourceUrl &&
					!video.seeking &&
					Math.abs(video.currentTime - restore.time) < 0.25
				) {
					finishPlaybackSourceRestore();
				}
				return;
			}
			setVideoLoaded(true);
			setHasError(false);
			if (!hasPlayedOnce) {
				setShowPlayButton(true);
			}
		};

		const handleCanPlay = () => {
			if (isRefreshingInitialPlaybackSource) {
				handleLoadedData();
				return;
			}
			setVideoLoaded(true);
			setHasError(false);
			if (!hasPlayedOnce) {
				setShowPlayButton(true);
			}
		};

		const handlePlay = () => {
			setHasPlayedOnce(true);
		};

		const refreshPlaybackSource = (
			sourceUrl: string,
			sourceType: ResolvedPlaybackSource["type"],
			keepPlayerVisible: boolean,
		) => {
			initialPlaybackSourceRetryPending.current = true;
			const snapshot = capturePlayback(video, playbackIntent.isPlaying());
			playbackToRestore.current = { ...snapshot, sourceUrl };
			replaceHeldTime(heldTime, video, snapshot.time);
			// A viewer who paused stays paused; the autoplay attribute would start
			// the new source on its own.
			if (keepPlayerVisible && !snapshot.wasPlaying) video.autoplay = false;
			setIsRefreshingInitialPlaybackSource(true);
			setHasError(false);
			if (!keepPlayerVisible) {
				setVideoLoaded(false);
				setShowPlayButton(false);
			}
			// The playlist route can sign the same URL again within a second, so a
			// retry that changes nothing moves on to the raw upload.
			const stopRetrying = () => {
				playbackToRestore.current = null;
				releaseHeldTime(heldTime);
				setIsRefreshingInitialPlaybackSource(false);
				if (
					shouldFallbackToRawPlaybackSource(
						sourceType,
						rawFallbackSrc,
						hasTriedRawFallback,
					)
				) {
					setHasTriedRawFallback(true);
					setPreferredSource("raw");
					setVideoLoaded(false);
					setHasError(false);
					setShowPlayButton(false);
					return;
				}
				setHasError(true);
			};
			void resolvedSrc
				.refetch()
				.then((result) => {
					if (
						!result.data ||
						result.data.url === playbackToRestore.current?.sourceUrl
					) {
						stopRetrying();
					}
				})
				.catch(stopRetrying)
				.finally(() => {
					initialPlaybackSourceRetryPending.current = false;
				});
		};

		const handleError = () => {
			if (initialPlaybackSourceRetryPending.current) return;
			const sourceUrl = resolvedSrc.data?.url;
			const sourceType = resolvedSrc.data?.type;
			// A signed URL refused after the page sat open has expired; signing it
			// again resumes where the viewer was.
			if (
				sourceUrl &&
				sourceType &&
				!video.currentSrc.startsWith("blob:") &&
				isSignedMediaUrl(sourceUrl) &&
				isMediaLoadError(video.error) &&
				sourceMayHaveExpired(sourceObtainedAt.current) &&
				signedSourceRefreshes.current.tryStart()
			) {
				refreshPlaybackSource(sourceUrl, sourceType, hasPlayedOnce);
				return;
			}
			// A server-rendered source never ran the client probe, so its failure
			// takes the path a failed probe would: playlist route, then raw.
			if (
				(!rawFallbackSrc || resolvedSrc.data?.fromServer) &&
				resolvedSrc.data?.fromInitialUrl &&
				sourceUrl &&
				!hasRetriedInitialPlaybackSource.current
			) {
				hasRetriedInitialPlaybackSource.current = true;
				refreshPlaybackSource(sourceUrl, "mp4", false);
				return;
			}
			if (
				shouldFallbackToRawPlaybackSource(
					resolvedSrc.data?.type,
					rawFallbackSrc,
					hasTriedRawFallback,
				)
			) {
				setHasTriedRawFallback(true);
				setPreferredSource("raw");
				setVideoLoaded(false);
				setHasError(false);
				setShowPlayButton(false);
				return;
			}

			playbackToRestore.current = null;
			releaseHeldTime(heldTime);
			setIsRefreshingInitialPlaybackSource(false);
			setHasError(true);
		};

		const cleanupCaptionTracks = bindCaptionTrackCueText(video, setCurrentCue);
		const playbackIntent = trackPlaybackIntent(video);
		const finishPlaybackSourceRestore = () => {
			const restore = playbackToRestore.current;
			if (!restore) return;
			playbackToRestore.current = null;
			setIsRefreshingInitialPlaybackSource(false);
			setVideoLoaded(true);
			setHasError(false);
			video.playbackRate = restore.playbackRate;
			if (restore.wasPlaying) void video.play().catch(() => undefined);
			releaseHeldTime(heldTime);
		};

		const handleLoadedMetadataWithTracks = () => {
			const restore = playbackToRestore.current;
			if (
				isRefreshingInitialPlaybackSource &&
				restore &&
				resolvedSrc.data?.url !== restore.sourceUrl
			) {
				const duration = video.duration;
				const time = Number.isFinite(duration)
					? Math.min(restore.time, Math.max(0, duration - 0.1))
					: restore.time;
				restore.time = time;
				if (time > 0) {
					try {
						video.currentTime = time;
						return;
					} catch {
						finishPlaybackSourceRestore();
						return;
					}
				}
				finishPlaybackSourceRestore();
				return;
			}
			if (isRefreshingInitialPlaybackSource) return;
			setVideoLoaded(true);
			setHasError(false);
			if (!hasPlayedOnce) {
				setShowPlayButton(true);
			}
		};
		const handleSeeked = () => {
			const restore = playbackToRestore.current;
			if (
				isRefreshingInitialPlaybackSource &&
				restore &&
				resolvedSrc.data?.url !== restore.sourceUrl
			) {
				finishPlaybackSourceRestore();
			}
		};

		// A pause once the new source starts loading is the viewer or another
		// player stopping this one, so the restore must not resume it; the
		// browser's own pause for a failed load arrives before that.
		const handleRestoreLoadStart = () => {
			const restore = playbackToRestore.current;
			if (restore && video.currentSrc !== restore.sourceUrl)
				restore.loadStarted = true;
		};
		const handleRestorePause = () => {
			const restore = playbackToRestore.current;
			if (restore?.loadStarted) restore.wasPlaying = false;
		};

		video.addEventListener("loadeddata", handleLoadedData);
		video.addEventListener("canplay", handleCanPlay);
		video.addEventListener("loadedmetadata", handleLoadedMetadataWithTracks);
		video.addEventListener("seeked", handleSeeked);
		video.addEventListener("play", handlePlay);
		video.addEventListener("error", handleError as EventListener);
		video.addEventListener("loadstart", handleRestoreLoadStart);
		video.addEventListener("pause", handleRestorePause);

		if (video.readyState === 4) {
			handleLoadedData();
		}

		return () => {
			video.removeEventListener("loadeddata", handleLoadedData);
			video.removeEventListener("canplay", handleCanPlay);
			video.removeEventListener("play", handlePlay);
			video.removeEventListener("error", handleError as EventListener);
			video.removeEventListener("seeked", handleSeeked);
			video.removeEventListener("loadstart", handleRestoreLoadStart);
			video.removeEventListener("pause", handleRestorePause);
			video.removeEventListener(
				"loadedmetadata",
				handleLoadedMetadataWithTracks,
			);
			cleanupCaptionTracks();
			playbackIntent.stop();
		};
	}, [
		hasPlayedOnce,
		hasTriedRawFallback,
		isRefreshingInitialPlaybackSource,
		rawFallbackSrc,
		resolvedSrc.data?.fromInitialUrl,
		resolvedSrc.data?.fromServer,
		resolvedSrc.data?.type,
		resolvedSrc.data?.url,
		resolvedSrc.refetch,
		resolvedSrc.isPending,
		videoRef.current,
	]);

	const isServerRenderedSource = Boolean(resolvedSrc.data?.fromServer);
	useEffect(() => {
		const video = videoRef.current;
		if (!video || !isServerRenderedSource) return;
		return replayMissedMediaEvents(video);
	}, [isServerRenderedSource, videoRef]);

	const hasVideo = Boolean(resolvedSrc.data);
	const startSpeed = disablePlaybackSpeedDial
		? null
		: normalizePlaybackSpeed(defaultPlaybackSpeed);
	useLayoutEffect(() => {
		const video = videoRef.current;
		if (video && startSpeed && hasVideo)
			startAtSpeed(video, videoId, startSpeed);
	}, [hasVideo, startSpeed, videoId, videoRef]);

	// The seek tooltip asks for a thumbnail on every render while the pointer is
	// over the bar (per animation frame). The capture snapshots the *displayed*
	// frame, so it is only accurate when hovering near the current playback position.
	// For distant timestamps, returning undefined lets MediaPlayerSeek render the
	// chapter title and timestamp without showing a misleading stale snapshot.
	// Re-encoding is pure waste until the video has actually moved; caching by
	// currentTime bounds the canvas + JPEG work to a few captures per second at most.
	const thumbnailCacheRef = useRef<{ time: number; url: string } | null>(null);
	const generateVideoFrameThumbnail = useCallback(
		(time: number): string | undefined => {
			const video = videoRef.current;
			if (!video) return undefined;
			if (
				!shouldCaptureLiveThumbnail({
					hoverTime: time,
					currentTime: video.currentTime,
				})
			) {
				return undefined;
			}
			const cached = thumbnailCacheRef.current;
			if (cached && Math.abs(cached.time - video.currentTime) < 0.25) {
				return cached.url;
			}
			const url = captureVideoFrameDataUrl({ video });
			if (url) {
				thumbnailCacheRef.current = { time: video.currentTime, url };
			}
			return url;
		},
		[videoRef],
	);

	const isUploadFailed = uploadProgress?.status === "failed";
	const isUploadError = uploadProgress?.status === "error";
	const showUploadFailureOverlay =
		isUploadFailed ||
		(isUploadError && !resolvedSrc.data && !resolvedSrc.isPending);
	const canRetryUploadProcessing = canRetryFailedProcessing(
		uploadProgress,
		canRetryProcessing,
	);
	const uploadFailureMessage = getUploadFailureMessage(
		uploadProgress,
		canRetryProcessing,
	);

	const retryProcessing = useCallback(async () => {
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
	}, [canRetryUploadProcessing, isRetryingProcessing, queryClient, videoId]);

	const prevUploadProgress =
		useRef<typeof uploadProgressRaw>(uploadProgressRaw);
	useEffect(() => {
		if (
			shouldReloadPlaybackAfterUploadCompletes(
				prevUploadProgress.current,
				uploadProgressRaw,
			)
		) {
			setVideoLoaded(false);
			setHasError(false);
			void queryClient.invalidateQueries({
				queryKey: [
					"resolvedSrc",
					videoSrc,
					rawFallbackSrc,
					enableCrossOrigin,
					preferredSource,
				],
			});
			onUploadComplete?.();
		}
		prevUploadProgress.current = uploadProgressRaw;
	}, [
		enableCrossOrigin,
		onUploadComplete,
		preferredSource,
		queryClient,
		rawFallbackSrc,
		uploadProgressRaw,
		videoSrc,
	]);

	const editRecoveryRefreshTriggeredRef = useRef(false);
	useEffect(() => {
		if (
			!blockPlaybackDuringProcessing ||
			uploadProgressRaw?.status !== "error" ||
			editRecoveryRefreshTriggeredRef.current
		) {
			return;
		}

		editRecoveryRefreshTriggeredRef.current = true;
		onUploadComplete?.();
	}, [
		blockPlaybackDuringProcessing,
		onUploadComplete,
		uploadProgressRaw?.status,
	]);

	const showPreparingOverlay =
		!videoLoaded &&
		!uploadProgress &&
		!hasError &&
		(!resolvedSrc.isSuccess || Boolean(resolvedSrc.data));
	const showPlaybackResolutionError =
		hasError && !uploadProgress && !resolvedSrc.data && !resolvedSrc.isPending;
	const showRawPlaybackBadge =
		showPlaybackStatusBadge && resolvedSrc.data?.type === "raw";
	const rawPlaybackBadgeLabel =
		uploadProgressRaw?.status === "error"
			? "Original upload"
			: "Optimizing video";
	const rawPlaybackBadgeDescription =
		uploadProgressRaw?.status === "error"
			? "The processed version is unavailable right now, so this page is playing the original uploaded file instead."
			: "This page is temporarily playing the original uploaded file while Cap finishes processing the optimized version for smoother playback and broader compatibility.";
	const blockPlaybackControls =
		((blockPlaybackDuringProcessing || !videoLoaded) && hasActiveProgress) ||
		showUploadFailureOverlay;

	return (
		<MediaPlayer
			onMouseEnter={() => setControlsVisible(true)}
			onMouseLeave={() => setControlsVisible(false)}
			onTouchStart={() => setControlsVisible(true)}
			onTouchEnd={() => setControlsVisible(false)}
			className={clsx(
				mediaPlayerClassName,
				"[&::-webkit-media-text-track-display]:!hidden",
			)}
			autoHide
		>
			{trackUploadProgress && (
				<UploadProgressTracker
					videoId={videoId}
					onChange={setUploadProgressRaw}
				/>
			)}
			{showUploadFailureOverlay && (
				<div className="flex absolute inset-0 flex-col px-3 gap-3 z-[20] justify-center items-center bg-black transition-opacity duration-300">
					<AlertTriangleIcon className="text-red-500 size-12" />
					<p className="text-gray-11 text-sm leading-relaxed text-center text-balance w-full max-w-[340px] mx-auto">
						{uploadFailureMessage}
					</p>
					{canRetryUploadProcessing && (
						<button
							type="button"
							onClick={retryProcessing}
							disabled={isRetryingProcessing}
							className="px-4 py-2 text-sm font-medium text-white bg-blue-500 rounded-full transition-colors disabled:opacity-60 disabled:cursor-not-allowed hover:bg-blue-600"
						>
							{isRetryingProcessing ? "Retrying..." : "Retry Processing"}
						</button>
					)}
				</div>
			)}
			{showPlaybackResolutionError && (
				<div className="flex absolute inset-0 flex-col px-3 gap-3 z-[20] justify-center items-center bg-black transition-opacity duration-300">
					<AlertTriangleIcon className="text-red-500 size-12" />
					<p className="text-gray-11 text-sm leading-relaxed text-center text-balance w-full max-w-[340px] mx-auto">
						Could not load a playable video source. Reload to try again.
					</p>
				</div>
			)}
			<div
				className={clsx(
					"flex absolute inset-0 z-10 rounded-xl justify-center items-center bg-black transition-opacity duration-300 overflow-visible",
					videoLoaded || !!uploadProgress || !showPreparingOverlay
						? "opacity-0 pointer-events-none"
						: "opacity-100",
				)}
			>
				<div className="flex flex-col gap-2 items-center">
					<LogoSpinner className="w-8 h-auto animate-spin sm:w-10" />
				</div>
			</div>
			{showRawPlaybackBadge && (
				<Tooltip>
					<TooltipTrigger asChild>
						<button
							type="button"
							className="absolute top-3 left-3 z-10 inline-flex items-center gap-1 rounded-full border border-white/10 bg-black/55 px-2 py-0.5 text-[11px] font-medium text-white/90 backdrop-blur-sm transition-colors hover:bg-black/70"
							aria-label={rawPlaybackBadgeDescription}
						>
							<InfoIcon className="size-3" />
							<span>{rawPlaybackBadgeLabel}</span>
						</button>
					</TooltipTrigger>
					<TooltipContent
						side="bottom"
						align="start"
						className="max-w-[260px] border border-white/10 bg-black/90 px-3 py-2 text-xs leading-relaxed text-white shadow-xl"
					>
						{rawPlaybackBadgeDescription}
					</TooltipContent>
				</Tooltip>
			)}
			{posterUrl ? (
				<VideoPoster
					src={posterUrl}
					visible={
						!hasPlayedOnce &&
						!showUploadFailureOverlay &&
						!showPlaybackResolutionError
					}
				/>
			) : (
				<VideoPreviewGif
					videoId={videoId}
					videoRef={videoRef}
					preload={
						!disablePreviewGif &&
						!hasActiveUpload &&
						!hasPlayedOnce &&
						!showUploadFailureOverlay &&
						!showPlaybackResolutionError
					}
					visible={
						!disablePreviewGif &&
						videoLoaded &&
						!hasPlayedOnce &&
						!showUploadFailureOverlay &&
						!showPlaybackResolutionError &&
						Boolean(resolvedSrc.data)
					}
				/>
			)}
			{resolvedSrc.data && (
				<MediaPlayerVideo
					src={iosLevelPatchedUrl ?? resolvedSrc.data.url}
					ref={videoRef}
					onLoadedData={() => {
						if (!isRefreshingInitialPlaybackSource) setVideoLoaded(true);
					}}
					onPlay={() => {
						setShowPlayButton(false);
						setHasPlayedOnce(true);
					}}
					crossOrigin={
						resolvedSrc.data.supportsCrossOrigin ? "anonymous" : undefined
					}
					playsInline
					autoPlay={autoplay}
					muted={muted || undefined}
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
			)}
			<AnimatePresence>
				{(blockPlaybackDuringProcessing || !videoLoaded) &&
					hasActiveProgress &&
					!showUploadFailureOverlay && (
						<>
							<motion.div
								initial={entering({ opacity: 0 })}
								animate={{ opacity: 1 }}
								exit={{ opacity: 0 }}
								transition={{ duration: 0.2 }}
								className="absolute inset-0 z-10 transition-all duration-300 bg-black/60 rounded-xl"
							/>
							<motion.div
								initial={entering({ opacity: 0, y: 10 })}
								animate={{ opacity: 1, y: 0 }}
								exit={{ opacity: 0, y: 10 }}
								transition={{ duration: 0.2 }}
								className="flex absolute bottom-3 left-3 gap-2 items-center z-20"
							>
								<span className="text-sm font-semibold text-white">
									{getProgressStatusText(
										isProcessing
											? "processing"
											: isGeneratingThumbnail
												? "generating_thumbnail"
												: "uploading",
									)}
									{uploadProgress?.progress != null &&
										uploadProgress.progress > 0 &&
										` ${Math.round(uploadProgress.progress)}%`}
								</span>
								<svg
									className="w-4 h-4 transform -rotate-90"
									viewBox="0 0 20 20"
								>
									<title>Progress</title>
									<circle
										cx="10"
										cy="10"
										r="8"
										stroke="currentColor"
										strokeWidth="3"
										fill="none"
										className="text-white/30"
									/>
									<circle
										cx="10"
										cy="10"
										r="8"
										stroke="currentColor"
										strokeWidth="3"
										fill="none"
										strokeLinecap="round"
										className="text-white transition-all duration-200 ease-out"
										style={{
											strokeDasharray: `${circumference} ${circumference}`,
											strokeDashoffset: `${calculateStrokeDashoffset(uploadProgress?.progress ?? 0, circumference)}`,
										}}
									/>
								</svg>
							</motion.div>
						</>
					)}
				{showPlayButton &&
					videoLoaded &&
					!hasPlayedOnce &&
					!showUploadFailureOverlay &&
					!showPlaybackResolutionError && (
						<EnteringDiv
							whileHover={{ scale: 1.1 }}
							whileTap={{ scale: 0.9 }}
							{...PLAY_BUTTON_ENTRANCE}
							animate={{ opacity: 1, y: 0 }}
							exit={{ opacity: 0, y: 10 }}
							transition={{ duration: 0.2 }}
							onClick={() => videoRef.current?.play()}
							className="player-brand-play flex absolute inset-0 z-10 justify-center items-center m-auto bg-blue-500 rounded-full transition-colors transform cursor-pointer hover:bg-blue-600 size-12 xs:size-20 md:size-32"
						>
							<FontAwesomeIcon
								icon={faPlay}
								className="text-white size-4 xs:size-8 md:size-12"
							/>
						</EnteringDiv>
					)}
			</AnimatePresence>
			{resolvedSrc.data &&
				videoLoaded &&
				!hasActiveProgress &&
				!showUploadFailureOverlay &&
				!showPlaybackResolutionError &&
				!disablePlaybackSpeedDial && (
					<MediaPlayerPlaybackSpeedDial
						fallbackDuration={playerDuration}
						show={showPlayButton && !hasPlayedOnce}
					/>
				)}
			{currentCue && toggleCaptions && (
				<div
					className={clsx(
						"absolute left-1/2 transform -translate-x-1/2 text-sm sm:text-xl z-40 pointer-events-none bg-black/80 text-white px-3 sm:px-4 py-1.5 sm:py-2 rounded-md text-center transition-all duration-300 ease-in-out",
						"max-w-[90%] sm:max-w-[480px] md:max-w-[600px]",
						controlsVisible || videoRef.current?.paused
							? "bottom-16 sm:bottom-24"
							: "bottom-3 sm:bottom-12",
					)}
				>
					{currentCue}
				</div>
			)}
			<MediaPlayerLoading />
			{!isUploading &&
				!isRefreshingInitialPlaybackSource &&
				!showUploadFailureOverlay &&
				!showPlaybackResolutionError && <MediaPlayerError />}
			<MediaPlayerVolumeIndicator />
			{callToAction &&
				videoLoaded &&
				!hasActiveProgress &&
				!showUploadFailureOverlay &&
				!showPlaybackResolutionError && (
					<CallToActionOverlay
						cta={callToAction}
						videoId={videoId}
						controlsDocked={externalTimeline && controlsPortalEl !== null}
					/>
				)}
			{showFloatingVolumeControl &&
				videoLoaded &&
				!showUploadFailureOverlay &&
				!showPlaybackResolutionError && (
					<div className="absolute bottom-3 left-3 z-50 rounded-full bg-black/45 p-1 text-white shadow-[0_8px_24px_rgba(0,0,0,0.35)] backdrop-blur-md">
						<MediaPlayerVolume expandable />
					</div>
				)}

			{mainControlsVisible &&
				markersReady &&
				(() => {
					const filteredComments = comments.filter(
						(comment) =>
							comment &&
							comment.timestamp !== null &&
							comment.id &&
							!(disableCommentStamps && comment.type === "text") &&
							!(disableReactionStamps && comment.type === "emoji"),
					);

					return filteredComments.map((comment) => {
						const position = (Number(comment.timestamp) / playerDuration) * 100;
						const containerPadding = 20;
						const availableWidth = `calc(100% - ${containerPadding * 2}px)`;
						const adjustedPosition = `calc(${containerPadding}px + (${position}% * ${availableWidth} / 100%))`;

						return (
							<CommentStamp
								key={comment.id}
								comment={comment}
								adjustedPosition={adjustedPosition}
								handleMouseEnter={handleMouseEnter}
								handleMouseLeave={handleMouseLeave}
								onSeek={onSeek}
								hoveredComment={hoveredComment}
							/>
						);
					});
				})()}

			{(() => {
				// Docked: the bar renders into the timeline deck's slot through a
				// portal. Same tree, same store; only where it paints changes. The
				// overrides pin it visible and static (twMerge drops the base
				// absolute/opacity-0/auto-hide classes).
				const docked = externalTimeline && controlsPortalEl !== null;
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
						mainControlsVisible={(arg: boolean) => setMainControlsVisible(arg)}
						isUploadingOrFailed={blockPlaybackControls}
					>
						{!docked && <MediaPlayerControlsOverlay className="rounded-b-xl" />}
						{!externalTimeline && (
							<MediaPlayerSeek
								fallbackDuration={playerDuration}
								tooltipThumbnailSrc={
									isMobile || !resolvedSrc.data?.supportsCrossOrigin
										? undefined
										: generateVideoFrameThumbnail
								}
							/>
						)}
						<div className="flex gap-2 items-center w-full">
							<div className="flex flex-1 gap-2 items-center">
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
									<MediaPlayerTime fallbackDuration={playerDuration} />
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
								<MediaPlayerPiP
									className={docked ? "max-sm:hidden" : undefined}
								/>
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
