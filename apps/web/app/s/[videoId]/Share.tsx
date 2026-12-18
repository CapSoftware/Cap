"use client";

import type { comments as commentsSchema } from "@cap/database/schema";
import type { ViewerSettingKey } from "@cap/web-backend";
import type { ImageUpload, Video } from "@cap/web-domain";
import { useQuery } from "@tanstack/react-query";
import clsx from "clsx";
import { Film } from "lucide-react";
import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import dynamic from "next/dynamic";
import { useRouter, useSearchParams } from "next/navigation";
import {
	Suspense,
	startTransition,
	use,
	useCallback,
	useEffect,
	useId,
	useLayoutEffect,
	useMemo,
	useOptimistic,
	useRef,
	useState,
} from "react";
import type { OrganizationSettings } from "@/app/(org)/dashboard/dashboard-data";
import { AppSurface } from "@/components/app-ui/app-surface";
import { AppButton } from "@/components/app-ui/button";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import type { ShareDashboardDestination } from "@/lib/share-dashboard-destination";
import type { SpaceUpNext } from "@/lib/space-up-next";
import {
	VideoStatusNotFoundError,
	videoStatusQueryOptions,
} from "@/lib/video-status-query";
import { CaptionProvider } from "./_components/CaptionContext";
import { seekLength } from "./_components/early-length";
import { PlaybackProvider } from "./_components/playback/PlaybackContext";
import { RelativeTime } from "./_components/RelativeTime";
import {
	ReactionLayer,
	type ReplayReaction,
} from "./_components/reactions/ReactionLayer";
import { ScreenshotStage } from "./_components/ScreenshotStage";
import { ShareVideo } from "./_components/ShareVideo";
import { type ShareView, ShareViewToggle } from "./_components/ShareViewToggle";
import { Sidebar } from "./_components/Sidebar";
import { Toolbar } from "./_components/Toolbar";
import { CommentDraftProvider } from "./_components/tabs/Activity/comment-drafts";
import { formatTimeAgo } from "./_components/tabs/Activity/utils";
import { TimelineSkeleton } from "./_components/timeline/TimelineSkeleton";
import type { FilmstripSource } from "./_components/timeline/useFilmstripFrames";
import type { VideoData } from "./types";

const importTimelineView = () => import("./_components/timeline/TimelineView");
const TimelineView = dynamic(importTimelineView, { ssr: false });

// Carries react-markdown; split out and only rendered once AI data actually
// exists, so videos without a summary never download it. SSR still renders
// the summary into the initial HTML when the data is already there.
const SummaryChapters = dynamic(() => import("./_components/SummaryChapters"));

/**
 * The interactive walkthrough behind the header's "How does this work?".
 * Relative, so a custom domain or a self-hosted deployment links at its own
 * copy of the post rather than back at cap.so.
 */
const TIMELINE_GUIDE_URL = "/blog/timeline-view";

const EMPTY_REPLAYS: ReplayReaction[] = [];

type CommentWithAuthor = typeof commentsSchema.$inferSelect & {
	authorName: string | null;
	authorImage: ImageUpload.ImageUrl | null;
};

export type CommentType = typeof commentsSchema.$inferSelect & {
	authorName?: string | null;
	authorImage?: ImageUpload.ImageUrl | null;
	sending?: boolean;
	/**
	 * The optimistic entry's temp id, carried onto the saved comment so lists
	 * can key the pair identically — the settle then updates the mounted card
	 * in place instead of remounting it (which would restart media playback).
	 */
	clientKey?: string;
};

const SESSION_STORAGE_KEY = "cap_tb_session_id";
const SESSION_TTL_MS = 30 * 60 * 1000; // 30 minutes

const ensureAnalyticsSessionId = () => {
	if (typeof window === "undefined") return "anonymous";
	try {
		const raw = window.localStorage.getItem(SESSION_STORAGE_KEY);
		const now = Date.now();
		if (raw) {
			const parsed = JSON.parse(raw) as { value: string; expiry: number };
			if (parsed?.value && parsed.expiry > now) return parsed.value;
		}
		if (typeof crypto === "undefined") return "anonymous";
		const newId =
			crypto.randomUUID?.() ??
			Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) =>
				byte.toString(16).padStart(2, "0"),
			).join("");
		window.localStorage.setItem(
			SESSION_STORAGE_KEY,
			JSON.stringify({ value: newId, expiry: now + SESSION_TTL_MS }),
		);
		return newId;
	} catch (error) {
		console.warn("Failed to persist analytics session id", error);
		return "anonymous";
	}
};

const trackVideoView = (payload: {
	videoId: string;
	orgId?: string | null;
	ownerId?: string | null;
}) => {
	if (typeof window === "undefined") return;
	const sessionId = ensureAnalyticsSessionId();
	const screen = window.screen;
	const body = {
		videoId: payload.videoId,
		orgId: payload.orgId,
		ownerId: payload.ownerId,
		sessionId,
		pathname: window.location.pathname,
		href: window.location.href,
		referrer: document.referrer,
		hostname: window.location.hostname,
		timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
		language: typeof navigator !== "undefined" ? navigator.language : undefined,
		locale:
			typeof navigator !== "undefined" && navigator.languages?.length
				? navigator.languages[0]
				: undefined,
		screen: screen
			? {
					width: screen.width,
					height: screen.height,
					colorDepth: screen.colorDepth,
				}
			: undefined,
		userAgent:
			typeof navigator !== "undefined" ? navigator.userAgent : undefined,
		occurredAt: new Date().toISOString(),
	};

	const serializedBody = JSON.stringify(body);

	if (
		typeof navigator !== "undefined" &&
		typeof navigator.sendBeacon === "function"
	) {
		try {
			const beaconPayload = new Blob([serializedBody], {
				type: "application/json",
			});
			const queued = navigator.sendBeacon(
				"/api/analytics/track",
				beaconPayload,
			);
			if (queued) {
				return;
			}
		} catch (error) {
			console.warn("Falling back to fetch for analytics tracking", error);
		}
	}

	void fetch("/api/analytics/track", {
		method: "POST",
		headers: { "Content-Type": "application/json" },
		body: serializedBody,
		keepalive: true,
	}).catch((error) => {
		if (error?.name !== "AbortError") {
			console.warn("Failed to track analytics event", error);
		}
	});
};

type AiGenerationStatus =
	| "QUEUED"
	| "PROCESSING"
	| "COMPLETE"
	| "ERROR"
	| "SKIPPED";

type TranscriptionStatus =
	| "PROCESSING"
	| "COMPLETE"
	| "ERROR"
	| "SKIPPED"
	| "NO_AUDIO";

interface ShareProps {
	data: VideoData;
	upNext?: Promise<SpaceUpNext | null> | null;
	initialPlaybackUrl?: Promise<string | null>;
	serverPlaybackUrl?: string | null;
	posterUrl?: string | null;
	comments: MaybePromise<CommentWithAuthor[]>;
	screenshotImageUrl?: string | null;
	customDomain: string | null;
	domainVerified: boolean;
	videoSettings?: OrganizationSettings | null;
	viewerId?: string | null;
	isEditProcessing: boolean;
	recordingStopped?: boolean;
	earlySegmentPlayback?: boolean;
	defaultPlaybackSpeed?: number;
	initialAiData?: {
		title?: string | null;
		summary?: string | null;
		chapters?: { title: string; start: number }[] | null;
		aiGenerationStatus?: AiGenerationStatus | null;
	} | null;
	aiGenerationAvailable: boolean;
	transcriptionGenerationAvailable: boolean;
	/** Server-resolved `?view=` so the first paint already has the right layout. */
	initialView?: ShareView;
	/** Server-resolved `?captions=off` so the player never flashes captions on before hiding them. */
	captionsInitiallyOff?: boolean;
	canRecordMedia?: boolean;
	viewerSignedIn?: boolean;
	/**
	 * The page header. Passed in rather than rendered above `Share` so the
	 * timeline view can swap it for a slim bar without the page owning which
	 * view is active.
	 */
	header?: React.ReactNode;
	titleBlock?: React.ReactNode;
	dashboardDestination?: ShareDashboardDestination | null;
}

const useVideoStatus = (
	videoId: Video.VideoId,
	availability: {
		aiGeneration: boolean;
		transcriptionGeneration: boolean;
	},
	initialData?: {
		transcriptionStatus?: string | null;
		name?: string | null;
		aiData?: {
			title?: string | null;
			summary?: string | null;
			chapters?: { title: string; start: number }[] | null;
			aiGenerationStatus?: AiGenerationStatus | null;
		} | null;
	},
	enabled: boolean = true,
) => {
	return useQuery({
		...videoStatusQueryOptions(videoId),
		initialData: initialData
			? {
					transcriptionStatus:
						initialData.transcriptionStatus as TranscriptionStatus | null,
					aiGenerationStatus:
						(initialData.aiData?.aiGenerationStatus as AiGenerationStatus) ||
						null,
					name: initialData.name ?? null,
					aiTitle: initialData.aiData?.title || null,
					summary: initialData.aiData?.summary || null,
					chapters: initialData.aiData?.chapters || null,
				}
			: undefined,
		enabled,
		refetchInterval: (query) => {
			if (query.state.error instanceof VideoStatusNotFoundError) return false;
			const data = query.state.data;
			if (!data) return 2000;

			const shouldContinuePolling = () => {
				if (!data.transcriptionStatus) {
					return availability.transcriptionGeneration;
				}

				if (data.transcriptionStatus === "PROCESSING") {
					return true;
				}

				if (
					data.transcriptionStatus === "ERROR" ||
					data.transcriptionStatus === "SKIPPED" ||
					data.transcriptionStatus === "NO_AUDIO"
				) {
					return false;
				}

				if (data.transcriptionStatus === "COMPLETE") {
					if (!availability.aiGeneration) {
						return false;
					}

					if (
						data.aiGenerationStatus === "SKIPPED" ||
						data.aiGenerationStatus === "ERROR" ||
						data.aiGenerationStatus === "COMPLETE"
					) {
						return false;
					}

					if (
						data.aiGenerationStatus === "QUEUED" ||
						data.aiGenerationStatus === "PROCESSING"
					) {
						return true;
					}

					if (
						!data.aiGenerationStatus &&
						!data.summary &&
						!data.chapters?.length
					) {
						return true;
					}

					return false;
				}

				return false;
			};

			return shouldContinuePolling() ? 2000 : false;
		},
		refetchIntervalInBackground: false,
		staleTime: 1000,
	});
};

export const Share = (props: ShareProps) => (
	<CommentDraftProvider key={props.data.id}>
		<ShareContent {...props} />
	</CommentDraftProvider>
);

const ShareContent = ({
	data,
	initialPlaybackUrl,
	serverPlaybackUrl = null,
	posterUrl = null,
	comments,
	screenshotImageUrl,
	initialAiData,
	videoSettings,
	viewerId,
	isEditProcessing,
	recordingStopped = false,
	earlySegmentPlayback = false,
	defaultPlaybackSpeed,
	aiGenerationAvailable,
	transcriptionGenerationAvailable,
	initialView = "classic",
	captionsInitiallyOff = false,
	canRecordMedia = false,
	viewerSignedIn = false,
	header,
	titleBlock,
	upNext = null,
}: ShareProps) => {
	const isScreenshot = data.isScreenshot === true;

	// The share page is always light. Arriving from a dark dashboard by client
	// navigation, the dashboard drops its theme class only after this page has
	// painted, so clear it first to avoid a frame of dark chrome.
	useLayoutEffect(() => {
		document.body.classList.remove("dark");
	}, []);
	// Memoized: a fresh Date each render would defeat the memoized `data`
	// objects below and re-render Sidebar's whole tree on every poll tick.
	const customCreatedAt = data.metadata?.customCreatedAt;
	const effectiveDate: Date = useMemo(
		() => (customCreatedAt ? new Date(customCreatedAt) : data.createdAt),
		[customCreatedAt, data.createdAt],
	);

	const playerRef = useRef<HTMLVideoElement | null>(null);
	const stageRef = useRef<HTMLDivElement | null>(null);
	const activityRef = useRef<{ scrollToBottom: () => void }>(null);
	const initialComments: CommentType[] =
		comments instanceof Promise ? use(comments) : comments;
	const [commentsData, setCommentsData] =
		useState<CommentType[]>(initialComments);
	const [optimisticComments, setOptimisticComments] = useOptimistic(
		commentsData,
		(state, newComment: CommentType) => {
			return [...state, newComment];
		},
	);

	const { data: videoStatus, error: videoStatusError } = useVideoStatus(
		data.id,
		{
			aiGeneration: aiGenerationAvailable,
			transcriptionGeneration: transcriptionGenerationAvailable,
		},
		{
			transcriptionStatus: data.transcriptionStatus,
			name: data.name,
			aiData: initialAiData,
		},
		!isScreenshot,
	);
	const router = useRouter();
	const videoWasDeleted = videoStatusError instanceof VideoStatusNotFoundError;
	useEffect(() => {
		if (videoWasDeleted) router.refresh();
	}, [videoWasDeleted, router]);

	const transcriptionStatus =
		videoStatus?.transcriptionStatus || data.transcriptionStatus;

	const aiData = useMemo(
		() => ({
			title: videoStatus?.aiTitle || null,
			summary: videoStatus?.summary || null,
			chapters: videoStatus?.chapters || null,
			aiGenerationStatus: videoStatus?.aiGenerationStatus || null,
		}),
		[videoStatus],
	);

	useEffect(() => {
		if (viewerId && viewerId === data.owner.id) {
			return;
		}

		trackVideoView({
			videoId: data.id,
			orgId: data.orgId,
			ownerId: data.owner.id,
		});
	}, [data.id, data.orgId, data.owner.id, viewerId]);

	const isDisabled = (setting: ViewerSettingKey) =>
		videoSettings?.[setting] ?? data.orgSettings?.[setting] ?? false;

	const areChaptersDisabled = isScreenshot || isDisabled("disableChapters");
	const isSummaryDisabled = isScreenshot || isDisabled("disableSummary");
	const areCaptionsDisabled = isScreenshot || isDisabled("disableCaptions");
	const areCommentStampsDisabled = isDisabled("disableComments");
	const areReactionStampsDisabled = isDisabled("disableReactions");
	const shouldShowLoading = () => {
		const hasVisibleAiSection = !isSummaryDisabled || !areChaptersDisabled;
		const hasAiData = Boolean(aiData.summary || aiData.chapters?.length);

		if (!hasVisibleAiSection || !aiGenerationAvailable || hasAiData) {
			return false;
		}

		if (!transcriptionStatus) {
			return transcriptionGenerationAvailable;
		}

		if (transcriptionStatus === "PROCESSING") {
			return true;
		}

		if (
			transcriptionStatus === "ERROR" ||
			transcriptionStatus === "SKIPPED" ||
			transcriptionStatus === "NO_AUDIO"
		) {
			return false;
		}

		if (transcriptionStatus === "COMPLETE") {
			if (
				aiData.aiGenerationStatus === "SKIPPED" ||
				aiData.aiGenerationStatus === "ERROR" ||
				aiData.aiGenerationStatus === "COMPLETE"
			) {
				return false;
			}
			if (
				aiData.aiGenerationStatus === "QUEUED" ||
				aiData.aiGenerationStatus === "PROCESSING"
			) {
				return true;
			}
			if (!aiData.aiGenerationStatus) {
				return true;
			}
		}

		return false;
	};

	const aiLoading = shouldShowLoading();

	const searchParams = useSearchParams();
	const initialSeekDone = useRef(false);

	useEffect(() => {
		if (data.source.type === "desktopSegments") return;
		if (!searchParams.has("recordingStopped")) return;

		const url = new URL(window.location.href);
		url.searchParams.delete("recordingStopped");
		window.history.replaceState(
			window.history.state,
			"",
			`${url.pathname}${url.search}${url.hash}`,
		);
	}, [data.source.type, searchParams]);

	const cancelPendingSeek = useRef<(() => void) | null>(null);

	const handleSeek = useCallback((time: number) => {
		cancelPendingSeek.current?.();
		const v =
			playerRef.current ??
			(document.querySelector("video") as HTMLVideoElement | null);
		if (!v) {
			console.warn("Video player not ready");
			return;
		}
		const seekOnce = (t: number) => {
			const length = seekLength(v, v.duration);
			const dur = Number.isFinite(length) && length > 0 ? length : null;
			const clamped = dur ? Math.max(0, Math.min(dur - 0.001, t)) : t;
			try {
				v.currentTime = clamped;
			} catch (e) {
				console.error("Failed to seek video:", e);
			}
		};
		if (v.readyState >= 1) {
			seekOnce(time);
			return;
		}
		// A timeline seek before metadata moves currentTime; don't undo it.
		const requestedFrom = v.currentTime;
		const cancel = () => {
			v.removeEventListener("canplay", handleReady);
			v.removeEventListener("loadedmetadata", handleReady);
			if (cancelPendingSeek.current === cancel)
				cancelPendingSeek.current = null;
		};
		const handleReady = () => {
			cancel();
			if (v.currentTime === requestedFrom) seekOnce(time);
		};
		v.addEventListener("canplay", handleReady, { once: true });
		v.addEventListener("loadedmetadata", handleReady, { once: true });
		cancelPendingSeek.current = cancel;
	}, []);

	useEffect(() => {
		if (initialSeekDone.current) return;
		const tParam = searchParams.get("t");
		if (isScreenshot) return;
		if (!tParam) return;
		const t = parseInt(tParam, 10);
		if (!Number.isFinite(t) || t < 0) return;

		const v =
			playerRef.current ??
			(document.querySelector("video") as HTMLVideoElement | null);
		if (v) {
			initialSeekDone.current = true;
			handleSeek(t);
			return;
		}

		const interval = setInterval(() => {
			const el =
				playerRef.current ??
				(document.querySelector("video") as HTMLVideoElement | null);
			if (el) {
				clearInterval(interval);
				initialSeekDone.current = true;
				handleSeek(t);
			}
		}, 200);

		const timeout = setTimeout(() => clearInterval(interval), 10000);

		return () => {
			clearInterval(interval);
			clearTimeout(timeout);
		};
	}, [searchParams, handleSeek, isScreenshot]);

	const handleOptimisticComment = useCallback(
		(comment: CommentType) => {
			startTransition(() => {
				setOptimisticComments(comment);
			});
			setTimeout(() => {
				activityRef.current?.scrollToBottom();
			}, 100);
		},
		[setOptimisticComments],
	);

	const handleCommentSuccess = useCallback((realComment: CommentType) => {
		startTransition(() => {
			setCommentsData((prev) => [...prev, realComment]);
		});
		if (!realComment.parentCommentId) {
			setTimeout(() => {
				activityRef.current?.scrollToBottom();
			}, 100);
		}
	}, []);

	// If the settle ever commits the saved comment while its optimistic twin is
	// still applied, both would render under the same clientKey; keep only the
	// settled one. Almost always a no-op passthrough.
	const visibleComments = useMemo(() => {
		const settledKeys = new Set<string>();
		for (const comment of optimisticComments)
			if (!comment.sending && comment.clientKey)
				settledKeys.add(comment.clientKey);
		if (settledKeys.size === 0) return optimisticComments;
		return optimisticComments.filter(
			(comment) => !(comment.sending && settledKeys.has(comment.id)),
		);
	}, [optimisticComments]);

	const reactionCounts = useMemo(() => {
		const counts = new Map<string, { count: number; mine: boolean }>();
		for (const comment of visibleComments) {
			if (comment.type !== "emoji") continue;
			const entry = counts.get(comment.content) ?? { count: 0, mine: false };
			entry.count += 1;
			if (viewerId && comment.authorId === viewerId) entry.mine = true;
			counts.set(comment.content, entry);
		}
		return counts;
	}, [visibleComments, viewerId]);

	const replayReactions = useMemo(() => {
		const list: ReplayReaction[] = [];
		for (const comment of visibleComments) {
			if (comment.type !== "emoji" || comment.timestamp === null) continue;
			list.push({
				id: comment.id,
				emoji: comment.content,
				timestamp: Number(comment.timestamp),
				name: comment.authorName ?? "Someone",
				createdAt: new Date(comment.createdAt),
			});
		}
		return list;
	}, [visibleComments]);

	// Stable identities for the spreads handed to ShareVideo and Sidebar —
	// without these, every Share render (each 2s status poll while a video is
	// processing) re-rendered both subtrees with brand-new `data` objects.
	const shareVideoData = useMemo(
		() => ({ ...data, transcriptionStatus }),
		[data, transcriptionStatus],
	);
	const sidebarData = useMemo(
		() => ({ ...data, createdAt: effectiveDate, transcriptionStatus }),
		[data, effectiveDate, transcriptionStatus],
	);

	const reduceMotion = useReducedMotion() ?? false;
	const [selectedView, setSelectedView] = useState<ShareView>(initialView);
	const [playbackUnavailable, setPlaybackUnavailable] = useState(false);
	// Screenshots have no timeline to show, and a comments-disabled video has
	// nothing to branch — both stay on the classic layout even if someone
	// hand-writes `?view=timeline`. Over-quota videos stay classic too: the
	// timeline deck's filmstrip would leak frames below the upgrade gate. So do
	// uploads and videos that can't play yet: there is nothing to scrub.
	const timelineAvailable =
		!isScreenshot &&
		!areCommentStampsDisabled &&
		data.ownerIsOverShareLimit !== true &&
		data.ownerIsOverDurationLimit !== true &&
		data.hasActiveUpload !== true &&
		!playbackUnavailable;
	// The toolbar has no moment to react or comment at while the stage shows a
	// recording, processing or failed state instead of a player.
	const mediaUnavailable =
		!isScreenshot &&
		(playbackUnavailable ||
			(data.hasActiveUpload === true && !earlySegmentPlayback));

	useEffect(() => {
		if (playbackUnavailable && selectedView === "timeline")
			setSelectedView("classic");
	}, [playbackUnavailable, selectedView]);

	// Where the timeline's filmstrip frames come from. Mirrors the source split
	// in `ShareVideo`: instant recordings have a result.mp4 a bare <video> can
	// seek; everything else is an HLS playlist. A still-uploading segments
	// source gets no strip — its playlist is in flux and not worth hammering.
	const filmstripSource = useMemo<FilmstripSource | null>(() => {
		if (isScreenshot) return null;
		const sourceType = data.source.type;
		if (sourceType === "desktopMP4" || sourceType === "webMP4") {
			return {
				src: `/api/playlist?userId=${data.owner.id}&videoId=${data.id}&videoType=mp4`,
				kind: "native",
			};
		}
		if (sourceType === "desktopSegments") {
			if (data.hasActiveUpload) return null;
			return {
				src: `/api/playlist?userId=${data.owner.id}&videoId=${data.id}&videoType=segments-master`,
				kind: "hls",
			};
		}
		return {
			src: `/api/playlist?userId=${data.owner.id}&videoId=${data.id}&videoType=video`,
			kind: "hls",
		};
	}, [
		isScreenshot,
		data.source.type,
		data.owner.id,
		data.id,
		data.hasActiveUpload,
	]);
	// The theater block hugs the video: width-driven height from the real
	// aspect ratio, capped so the deck below stays reachable without scrolling.
	const stageAspect =
		data.width && data.height && data.width > 0 && data.height > 0
			? data.width / data.height
			: 16 / 9;

	const view: ShareView = timelineAvailable ? selectedView : "classic";
	const [morphing, setMorphing] = useState(false);
	const [stageFullscreen, setStageFullscreen] = useState(false);
	const [timelineRecording, setTimelineRecording] = useState(false);
	// The deck row the player's control bar portals into while the timeline is
	// up. Null until the lazily-loaded deck mounts; the bar stays on the video
	// (and returns there for fullscreen, which hides the deck).
	const [controlsSlot, setControlsSlot] = useState<HTMLElement | null>(null);

	const setViewAndUrl = useCallback((next: ShareView) => {
		setSelectedView(next);
		if (typeof window === "undefined") return;
		const url = new URL(window.location.href);
		if (next === "timeline") url.searchParams.set("view", "timeline");
		else url.searchParams.delete("view");
		// replaceState, not router.replace: the view is a presentation detail and
		// a Next navigation here would re-render the tree and remount the player.
		window.history.replaceState(
			window.history.state,
			"",
			`${url.pathname}${url.search}${url.hash}`,
		);
	}, []);

	const prefetchTimeline = useCallback(() => {
		void importTimelineView();
	}, []);

	// A toggle mid-fullscreen would rip the video out of the fullscreen element,
	// so disable it for as long as the stage owns the screen.
	useEffect(() => {
		const syncFullscreen = () => {
			const active = document.fullscreenElement;
			// `contains` is inclusive, so this also covers the stage itself.
			setStageFullscreen(Boolean(active && stageRef.current?.contains(active)));
		};
		syncFullscreen();
		document.addEventListener("fullscreenchange", syncFullscreen);
		return () =>
			document.removeEventListener("fullscreenchange", syncFullscreen);
	}, []);

	// T flips Player/Timeline, under the same guards as the toggle itself.
	useEffect(() => {
		if (!timelineAvailable) return;

		const handleKeyDown = (event: KeyboardEvent) => {
			if (event.key !== "t" && event.key !== "T") return;
			if (event.repeat || event.defaultPrevented) return;
			if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey)
				return;
			const target = event.target;
			if (
				target instanceof HTMLInputElement ||
				target instanceof HTMLTextAreaElement ||
				target instanceof HTMLSelectElement ||
				(target instanceof HTMLElement &&
					(target.isContentEditable ||
						target.closest(
							'[role="combobox"],[role="listbox"],[role="menu"],[contenteditable]',
						)))
			) {
				return;
			}
			// Open dialogs and menus keep their own keys, and the shortcut only
			// fires while watching: nothing focused, or focus on the player,
			// stage or toolbar.
			if (
				document.querySelector(
					'[role="dialog"][data-state="open"],[role="alertdialog"],[role="menu"]',
				)
			) {
				return;
			}
			const active = document.activeElement;
			if (
				active &&
				active !== document.body &&
				!active.closest(
					'[data-slot="media-player"],[data-share-stage],[data-share-toolbar]',
				)
			) {
				return;
			}
			if (stageFullscreen || timelineRecording) return;
			event.preventDefault();
			setViewAndUrl(view === "timeline" ? "classic" : "timeline");
		};

		window.addEventListener("keydown", handleKeyDown);
		return () => window.removeEventListener("keydown", handleKeyDown);
	}, [
		timelineAvailable,
		stageFullscreen,
		timelineRecording,
		view,
		setViewAndUrl,
	]);

	const isOwner = viewerId === data.owner.id;
	const hasSummaryContent =
		Boolean(aiData.summary?.trim()) ||
		(!areChaptersDisabled && Boolean(aiData.chapters?.length));
	const summaryInProgress =
		aiData.aiGenerationStatus === "QUEUED" ||
		aiData.aiGenerationStatus === "PROCESSING";
	const showSummaryTab =
		!isSummaryDisabled &&
		(isOwner || (data.owner.isPro && (hasSummaryContent || summaryInProgress)));
	const visibleTabs = [
		...(view === "classic" && !areCommentStampsDisabled
			? [{ id: "activity", label: "Comments" } as const]
			: []),
		...(showSummaryTab ? [{ id: "summary", label: "Summary" } as const] : []),
		...(!isScreenshot && !isDisabled("disableTranscript")
			? [{ id: "transcript", label: "Transcript" } as const]
			: []),
	];
	const showRail = visibleTabs.length > 0;
	const [railCollapsed, setRailCollapsed] = useState(false);
	const [activeRailTab, setActiveRailTab] = useState<string>(
		recordingStopped && visibleTabs.some((tab) => tab.id === "transcript")
			? "transcript"
			: (visibleTabs[0]?.id ?? "activity"),
	);
	const [requestedCommentId, setRequestedCommentId] = useState<string | null>(
		null,
	);
	const clearRequestedComment = useCallback(
		() => setRequestedCommentId(null),
		[],
	);
	useEffect(() => {
		if (!requestedCommentId || stageFullscreen || timelineRecording) return;
		if (view === "timeline") setViewAndUrl("classic");
		setRailCollapsed(false);
	}, [
		requestedCommentId,
		stageFullscreen,
		timelineRecording,
		view,
		setViewAndUrl,
	]);

	const sidebarId = useId();
	const showDetailsBelowPlayer =
		(showSummaryTab && railCollapsed) ||
		(isSummaryDisabled && !areChaptersDisabled);

	const toggleRail = useCallback(() => {
		setRailCollapsed((collapsed) => !collapsed);
	}, []);

	const showSidebarButton = showRail && railCollapsed && (
		<AppButton
			variant="secondary"
			onClick={toggleRail}
			aria-controls={sidebarId}
			aria-expanded={false}
			className="hidden lg:inline-flex"
		>
			<ChevronGlyph direction="left" />
			Show sidebar
		</AppButton>
	);

	return (
		<CaptionProvider
			videoId={data.id}
			transcriptionStatus={transcriptionStatus}
		>
			<PlaybackProvider
				videoRef={playerRef}
				stageRef={stageRef}
				fallbackDuration={data.duration}
			>
				<AppSurface />
				{/*
				 * The page bar. It spans the video column AND the comments rail, so
				 * the rail hangs beneath it. It stays in both views: it carries the
				 * way back, Share, Copy link and Manage, and owns their dialogs.
				 */}
				<header className="shrink-0 border-b border-app-line bg-app-surface px-4 [color-scheme:light] lg:px-6">
					{header}
				</header>

				{/*
				 * The two-pane shell. On desktop the page itself no longer scrolls
				 * (see `page.tsx`): the video column scrolls inside the left pane and
				 * the comments rail runs the full height beside it.
				 * Phones stack the two and scroll the document as normal.
				 */}
				<div className="flex flex-col flex-1 min-h-0 [color-scheme:light] lg:flex-row">
					<div className="flex flex-col flex-1 min-w-0 lg:overflow-y-auto">
						{/* Gutters live here rather than on the page, so the rail can sit
						    flush against the viewport edge while the video stays centred
						    inside what's left. On a phone held sideways the column is
						    narrowed until the whole frame fits the screen's height. */}
						<div
							className={clsx(
								"flex flex-col flex-1 px-4 mx-auto w-full max-w-[80rem] lg:px-8 min-[1800px]:max-w-[96rem] min-[2300px]:max-w-[112rem]",
								// Classic frames the video at 16:9, so that is the ratio to fit.
								view === "classic" &&
									!isScreenshot &&
									"[@media(orientation:landscape)_and_(max-height:500px)]:max-w-[calc((100svh-5.5rem)*16/9+2rem)]",
							)}
						>
							{/*
							 * Classic: a normal page section with bottom padding. Timeline: the
							 * card sizes itself to the video's aspect ratio (viewport-capped)
							 * and floats in the middle of the leftover viewport — the page above
							 * keeps this wrapper in a flex column, so flex-1 + justify-center is
							 * all the vertical centring takes. (Desktop only; small screens keep
							 * natural flow.)
							 */}
							<div
								className={clsx(
									view === "timeline"
										? "mt-2 pb-6 lg:mt-0 lg:pb-0 lg:flex lg:flex-1 lg:flex-col lg:justify-center"
										: "mt-4 pb-4 lg:pb-8",
								)}
							>
								{timelineAvailable && view === "timeline" && (
									// The top edge of the player card. It sits flush on the grid
									// below (which carries the bottom corners and the rest of the
									// border), so the two read as one contained, rounded unit,
									// centred at the same width. Classic view's toggle lives under
									// the player instead. On narrow phones the row wraps, so the
									// toggle drops under the title instead of squeezing it.
									<div className="mx-auto flex min-h-14 w-full max-w-6xl flex-wrap items-center justify-between gap-x-3 gap-y-2 rounded-t-xl border border-b-0 border-app-line bg-app-surface px-5 py-2">
										<div className="flex min-w-0 flex-1 basis-[12rem] items-center gap-3">
											<SignedImageUrl
												image={data.owner.image}
												name={data.owner.name ?? "Someone"}
												className="size-8 shrink-0 rounded-full max-sm:hidden"
												letterClass="text-xs font-medium"
											/>
											<div className="min-w-0">
												<h1 className="line-clamp-2 font-medium text-ui text-fg-1 sm:line-clamp-1">
													{videoStatus?.name ?? data.name}
												</h1>
												<p className="truncate text-caption text-fg-2">
													{data.owner.name ?? "Someone"}
													{" · "}
													<RelativeTime
														date={effectiveDate}
														format={formatTimeAgo}
													/>
												</p>
											</div>
										</div>
										<div className="flex shrink-0 items-center gap-2">
											{showSidebarButton}
											{/* New surface, so it carries its own explainer. Opens in a
											    tab of its own: leaving the page would drop playback and
											    anything half-typed in the composer. Same shell as the
											    Player/Timeline toggle beside it, so the row reads as one
											    family of controls. */}
											<a
												href={TIMELINE_GUIDE_URL}
												target="_blank"
												rel="noreferrer"
												title="How does the timeline work?"
												className="inline-flex shrink-0 items-center rounded-full border border-app-line bg-app-sunken p-0.5 text-xs font-medium text-fg-2 transition-colors duration-150 hover:text-fg-1 focus-ring hit max-sm:hidden"
											>
												<span className="flex items-center gap-1.5 rounded-full px-3 py-1">
													<svg
														viewBox="0 0 16 16"
														className="size-3.5 shrink-0 fill-current"
														aria-hidden
													>
														<title>How does this work?</title>
														<path d="M8 1.5a6.5 6.5 0 1 0 0 13 6.5 6.5 0 0 0 0-13Zm0 1.2a5.3 5.3 0 1 1 0 10.6A5.3 5.3 0 0 1 8 2.7Zm0 1.6c-1.2 0-2.1.7-2.4 1.8a.6.6 0 0 0 1.15.34c.16-.55.6-.94 1.25-.94.7 0 1.2.44 1.2 1.03 0 .45-.2.73-.78 1.14-.66.47-.99.94-.96 1.72a.6.6 0 0 0 1.2-.04c-.02-.35.1-.53.53-.83.75-.53 1.21-1.08 1.21-2 0-1.25-1.02-2.22-2.4-2.22Zm0 6.05a.75.75 0 1 0 0 1.5.75.75 0 0 0 0-1.5Z" />
													</svg>
													<span className="hidden md:inline">
														How does this work?
													</span>
												</span>
											</a>
											<ShareViewToggle
												view={view}
												onChange={setViewAndUrl}
												// Fullscreen: a morph would rip the video out of the
												// fullscreen element. Recording: leaving the timeline
												// unmounts the recorder and silently discards the take.
												disabled={stageFullscreen || timelineRecording}
												prefetch={prefetchTimeline}
											/>
										</div>
									</div>
								)}

								{/*
								 * One grid, two arrangements. The stage below is a single JSX node
								 * at a single tree position in both views. Only its grid placement
								 * and its siblings change, because remounting it would tear down
								 * the media-chrome store inside the player and restart playback.
								 */}
								<div
									className={clsx(
										"grid relative",
										// In timeline view the grid is the body of the player card:
										// contained, centred, bottom corners rounded (the title row
										// above carries the top ones). Background clips to the radius
										// on its own, so no overflow-clip — the shelf's cards must
										// escape.
										view === "timeline"
											? "mx-auto w-full max-w-6xl gap-0 rounded-b-xl border border-t-0 border-app-line bg-app-surface"
											: "gap-3 lg:gap-4",
										// One column in both views: the comments rail left the grid to
										// become a full-height pane beside it.
										"lg:grid-cols-1",
									)}
								>
									<motion.div
										ref={stageRef}
										data-share-stage=""
										layout
										data-morphing={morphing ? "" : undefined}
										onLayoutAnimationStart={() => setMorphing(true)}
										onLayoutAnimationComplete={() => setMorphing(false)}
										transition={
											reduceMotion
												? { duration: 0 }
												: {
														type: "spring",
														stiffness: 260,
														damping: 32,
														mass: 0.9,
													}
										}
										className={clsx(
											"min-w-0",
											// Contained card, not full-bleed: the unit keeps the page's
											// gutters and sits centred with everything else.
											view === "timeline"
												? "lg:col-span-full lg:row-start-1"
												: "lg:col-start-1 lg:row-start-1",
										)}
									>
										{/*
										 * Classic: a white page card holding the video. Timeline: the
										 * screen at the top of the card, edge to edge and squared off,
										 * with the light chrome (strip, comments, controls) below it.
										 */}
										<div
											className={clsx(
												"overflow-visible relative transition-[border-radius] duration-300",
												// Timeline: the screen, sized by the video's own aspect ratio
												// (style below), so a landscape recording meets the strip
												// with no bar of black under it. It stays dark — the screen
												// is the one part of the card that isn't chrome, same as the
												// black box classic view paints inside its white card. The
												// colour is the player's dark `--background` token spelled
												// out (a `dark` class here would restyle every overlay
												// inside the stage).
												// The 404px budget covers the page bar, the card's own chrome
												// (title row, strip, shelf, bar) and page margins, so the centred card
												// always fits the viewport — justify-center clips at the
												// top if its content overflows.
												// The 280px floor is desktop-only: on a phone it would beat
												// the aspect ratio and letterbox the video away from the
												// strip. The 65svh cap keeps a portrait video from pushing
												// the deck below the fold; the video pillarboxes inside.
												view === "timeline"
													? "rounded-none bg-[hsl(224,71.4%,4.1%)] w-full max-h-[65svh] lg:min-h-[280px] lg:max-h-[calc(100vh-404px)]"
													: isScreenshot
														? undefined
														: "rounded-xl bg-black aspect-video shadow-app-md [@media(orientation:landscape)_and_(max-height:500px)]:mx-auto [@media(orientation:landscape)_and_(max-height:500px)]:w-[min(100%,calc((100svh-5.5rem)*16/9))]",
											)}
											style={
												view === "timeline"
													? { aspectRatio: String(stageAspect) }
													: undefined
											}
										>
											<div
												className={
													// A screenshot sizes its own frame from the capture, so it
													// sits in flow instead of inside a fixed 16:9 box.
													isScreenshot
														? undefined
														: view === "timeline"
															? "absolute inset-0 overflow-visible"
															: "absolute inset-0 overflow-visible rounded-xl"
												}
											>
												{isScreenshot ? (
													<>
														<ScreenshotStage
															src={screenshotImageUrl}
															alt={data.name}
															width={data.width}
															height={data.height}
														/>
														{!areReactionStampsDisabled && (
															<ReactionLayer
																reactions={EMPTY_REPLAYS}
																replay={false}
															/>
														)}
													</>
												) : (
													<ShareVideo
														initialPlaybackUrl={initialPlaybackUrl}
														serverPlaybackUrl={serverPlaybackUrl}
														posterUrl={posterUrl}
														data={shareVideoData}
														comments={comments}
														areChaptersDisabled={areChaptersDisabled}
														areCaptionsDisabled={areCaptionsDisabled}
														captionsInitiallyOff={captionsInitiallyOff}
														// The deck under the video owns seeking, the clock and
														// comments in timeline view; duplicating them inside the
														// video reads as two players. Fullscreen hides the deck,
														// so the in-video versions come back for its duration.
														externalTimeline={
															view === "timeline" && !stageFullscreen
														}
														controlsPortalEl={
															view === "timeline" && !stageFullscreen
																? controlsSlot
																: null
														}
														areCommentStampsDisabled={
															areCommentStampsDisabled ||
															(view === "timeline" && !stageFullscreen)
														}
														areReactionStampsDisabled={
															areReactionStampsDisabled ||
															(view === "timeline" && !stageFullscreen)
														}
														chapters={aiData?.chapters ?? undefined}
														aiGenerationStatus={aiData?.aiGenerationStatus}
														canRetryProcessing={viewerId === data.owner.id}
														canFinalizeDesktopSegments={
															viewerId === data.owner.id
														}
														showPlaybackStatusBadge={viewerId === data.owner.id}
														isEditProcessing={isEditProcessing}
														recordingStopped={recordingStopped}
														earlySegmentPlayback={earlySegmentPlayback}
														defaultPlaybackSpeed={defaultPlaybackSpeed}
														viewerIsOwner={viewerId === data.owner.id}
														callToAction={data.callToAction}
														upNext={upNext}
														// Inside the player root so floats stay up in
														// fullscreen. The timeline deck draws reactions on its
														// own strip, so they only float over the video there
														// when fullscreen hides the deck.
														overlay={
															!areReactionStampsDisabled &&
															(view === "classic" || stageFullscreen) ? (
																<ReactionLayer reactions={replayReactions} />
															) : null
														}
														onPlaybackUnavailableChange={setPlaybackUnavailable}
														ref={playerRef}
													/>
												)}
											</div>
										</div>
									</motion.div>

									<AnimatePresence mode="popLayout" initial={false}>
										{view === "classic" ? (
											<motion.div
												key="toolbar"
												className="lg:col-span-full lg:row-start-2"
												initial={{ opacity: 0 }}
												animate={{ opacity: 1 }}
												exit={{ opacity: 0 }}
												transition={{ duration: reduceMotion ? 0 : 0.14 }}
											>
												<div className="flex flex-col gap-3">
													<div className="group/playback flex items-center justify-center gap-2 sm:justify-between sm:gap-3">
														<div className="min-w-0 max-w-full max-sm:flex-1">
															<Toolbar
																onViewComment={setRequestedCommentId}
																commentListVisible={
																	showRail &&
																	!railCollapsed &&
																	activeRailTab === "activity"
																}
																onOptimisticComment={handleOptimisticComment}
																onCommentSuccess={handleCommentSuccess}
																disableComments={areCommentStampsDisabled}
																disableReactions={areReactionStampsDisabled}
																canRecordMedia={canRecordMedia && !isScreenshot}
																data={data}
																reactionCounts={reactionCounts}
																mediaUnavailable={mediaUnavailable}
															/>
														</div>
														{(timelineAvailable || showSidebarButton) && (
															<div className="flex shrink-0 items-center gap-2 max-sm:group-has-[textarea]/playback:hidden">
																{timelineAvailable && (
																	<>
																		<div className="hidden sm:flex">
																			<ShareViewToggle
																				view={view}
																				onChange={setViewAndUrl}
																				disabled={
																					stageFullscreen || timelineRecording
																				}
																				prefetch={prefetchTimeline}
																			/>
																		</div>
																		<button
																			type="button"
																			aria-label="Switch to Timeline"
																			title="Switch to Timeline"
																			aria-keyshortcuts="t"
																			onClick={() => setViewAndUrl("timeline")}
																			disabled={
																				stageFullscreen || timelineRecording
																			}
																			onPointerEnter={prefetchTimeline}
																			onFocus={prefetchTimeline}
																			className="inline-flex size-10 items-center justify-center rounded-full border border-app-line bg-app-surface text-fg-2 shadow-app-xs hover:bg-app-hover hover:text-fg-1 focus-ring sm:hidden"
																		>
																			<Film className="size-4" aria-hidden />
																		</button>
																	</>
																)}
																{showSidebarButton}
															</div>
														)}
													</div>
													{titleBlock && (
														<div className="min-w-0">{titleBlock}</div>
													)}
												</div>
											</motion.div>
										) : (
											// The band runs its own enter/exit; this wrapper only exists
											// to give popLayout a motion child to pop out of the grid.
											<motion.div
												key="timeline"
												className="lg:col-span-full lg:row-start-2"
											>
												<Suspense fallback={<TimelineSkeleton />}>
													<TimelineView
														comments={visibleComments}
														videoId={data.id}
														chapters={aiData?.chapters ?? undefined}
														transcriptionStatus={transcriptionStatus}
														filmstripSource={filmstripSource}
														onOptimisticComment={handleOptimisticComment}
														onCommentSuccess={handleCommentSuccess}
														canRecordMedia={canRecordMedia}
														viewerSignedIn={viewerSignedIn}
														disableReactions={areReactionStampsDisabled}
														onRecordingActiveChange={setTimelineRecording}
														onControlsSlotChange={setControlsSlot}
													/>
												</Suspense>
											</motion.div>
										)}
									</AnimatePresence>

									<AnimatePresence mode="popLayout" initial={false}>
										{view === "classic" && showDetailsBelowPlayer && (
											<motion.div
												key="summary"
												className="hidden lg:block lg:col-span-full lg:row-start-3"
												initial={{ opacity: 0 }}
												animate={{ opacity: 1 }}
												exit={{ opacity: 0 }}
												transition={{ duration: reduceMotion ? 0 : 0.14 }}
											>
												{!isScreenshot && aiLoading && (
													<div className="p-4 animate-pulse new-card-style">
														<div className="space-y-6">
															<div>
																<div className="mb-3 w-24 h-6 bg-app-sunken rounded"></div>
																<div className="mb-4 w-32 h-3 bg-app-hover rounded"></div>
																<div className="space-y-3">
																	<div className="w-full h-4 bg-app-sunken rounded"></div>
																	<div className="w-5/6 h-4 bg-app-sunken rounded"></div>
																	<div className="w-4/5 h-4 bg-app-sunken rounded"></div>
																	<div className="w-full h-4 bg-app-sunken rounded"></div>
																	<div className="w-3/4 h-4 bg-app-sunken rounded"></div>
																</div>
															</div>

															<div>
																<div className="mb-4 w-24 h-6 bg-app-sunken rounded"></div>
																<div className="space-y-2">
																	{[1, 2, 3, 4].map((i) => (
																		<div
																			key={i}
																			className="flex items-center p-2"
																		>
																			<div className="mr-3 w-12 h-4 bg-app-sunken rounded"></div>
																			<div className="flex-1 h-4 bg-app-sunken rounded"></div>
																		</div>
																	))}
																</div>
															</div>
														</div>
													</div>
												)}

												{/* Mirrors the component's own empty-state bail-out so the
												    chunk is never fetched for a video with nothing to show. */}
												{!isScreenshot &&
													!aiLoading &&
													((!isSummaryDisabled && Boolean(aiData.summary)) ||
														(!areChaptersDisabled &&
															(aiData.chapters?.length ?? 0) > 0)) && (
														<SummaryChapters
															isSummaryDisabled={isSummaryDisabled}
															areChaptersDisabled={areChaptersDisabled}
															handleSeek={handleSeek}
															aiData={aiData}
															aiLoading={aiLoading}
														/>
													)}
											</motion.div>
										)}
									</AnimatePresence>
								</div>
							</div>
						</div>
					</div>

					{/*
					 * The comments rail. Full height, flush to the viewport edge and
					 * scrolling independently of the video column — the panel is the
					 * one part of this page whose usefulness is measured in vertical
					 * space. Collapsing animates the width away; the pane stays mounted
					 * so the open tab and scroll position survive the round trip. In
					 * timeline view it holds Summary and Transcript only.
					 */}
					{showRail && (
						<aside
							id={sidebarId}
							className={clsx(
								"shrink-0 px-4 pb-8 lg:p-0 lg:h-full lg:overflow-hidden",
								reduceMotion
									? undefined
									: "lg:transition-[width] lg:duration-300 lg:ease-out",
								railCollapsed
									? "lg:w-0"
									: "lg:w-[23rem] xl:w-[25rem] min-[1800px]:w-[27rem]",
							)}
						>
							<div
								className={clsx(
									"lg:h-full lg:py-4 lg:pr-4 lg:w-[23rem] xl:w-[25rem] min-[1800px]:w-[27rem]",
									railCollapsed && "lg:invisible",
								)}
							>
								<Sidebar
									sidebarId={sidebarId}
									data={sidebarData}
									visibleTabs={visibleTabs}
									isOwner={isOwner}
									videoSettings={videoSettings}
									requestedCommentId={requestedCommentId}
									clearRequestedComment={clearRequestedComment}
									setCommentsData={setCommentsData}
									optimisticComments={visibleComments}
									setOptimisticComments={setOptimisticComments}
									handleCommentSuccess={handleCommentSuccess}
									onSeek={isScreenshot ? undefined : handleSeek}
									isScreenshot={isScreenshot}
									videoId={data.id}
									aiData={aiData}
									aiGenerationEnabled={aiGenerationAvailable}
									recordingStopped={recordingStopped}
									canRecordMedia={canRecordMedia}
									onCollapse={toggleRail}
									onActiveTabChange={setActiveRailTab}
									ref={activityRef}
								/>
							</div>
						</aside>
					)}
				</div>
			</PlaybackProvider>
		</CaptionProvider>
	);
};

function ChevronGlyph({ direction }: { direction: "left" | "right" }) {
	return (
		<svg
			viewBox="0 0 16 16"
			className={clsx(
				"size-4 fill-current",
				direction === "right" && "rotate-180",
			)}
			aria-hidden
		>
			<title>{direction === "left" ? "Expand" : "Collapse"}</title>
			<path d="M10.3 3.3a.6.6 0 0 1 0 .85L6.45 8l3.85 3.85a.6.6 0 1 1-.85.85l-4.27-4.27a.6.6 0 0 1 0-.86L9.45 3.3a.6.6 0 0 1 .85 0Z" />
		</svg>
	);
}
