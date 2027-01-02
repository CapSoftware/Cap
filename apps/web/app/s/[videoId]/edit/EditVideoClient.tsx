"use client";

import type { VideoEditSpec } from "@cap/database/types";
import {
	Button,
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@cap/ui";
import type { Video } from "@cap/web-domain";
import {
	ChevronLeft,
	ChevronRight,
	Minus,
	Pause,
	Play,
	Plus,
	Redo2,
	RotateCcw,
	Scissors,
	Trash2,
	Undo2,
	X,
} from "lucide-react";
import { useRouter } from "next/navigation";
import {
	Fragment,
	memo,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
	useSyncExternalStore,
} from "react";
import {
	restoreVideoToOriginal,
	saveVideoEdits,
} from "@/actions/videos/save-edits";
import { toast } from "@/components/lazy-toast";
import { getClientErrorMessage } from "@/lib/client-error-message";
import { formatClock, formatClockWithHundredths } from "@/lib/player-time";
import {
	clearTimelineDraft,
	getTimelineDraftKey,
	getTimelineDraftStorage,
	readTimelineDraft,
	writeTimelineDraft,
} from "@/lib/video-edit-drafts";
import {
	areEditSpecsEquivalent,
	areTimelineStatesEquivalent,
	createTimelineHistory,
	createTimelineState,
	deleteSelectedTimelineSegment,
	deleteTimelineRanges,
	findNextPlayableTime,
	findNextPlayableTimeInRanges,
	findPlayableRangeIndex,
	getEditSpecOutputDuration,
	getTimelineDisplayDuration,
	getTimelineDisplaySegments,
	getTimelineDisplaySplitPoints,
	getTimelineEditSpec,
	getTimelineKeepRanges,
	getTimelineSegments,
	mapSourceTimeToOutputTime,
	mapTimelineDisplayTimeToSourceTime,
	mapTimelineSourceTimeToDisplayTime,
	pushTimelineHistory,
	redoTimelineHistory,
	removeTimelineDisplaySplitPoint,
	selectTimelineSegment,
	splitTimelineAt,
	type TimelineHistory,
	trimTimelineClipEdge,
	undoTimelineHistory,
	type VideoTimelineSegment,
	type VideoTimelineState,
} from "@/lib/video-edits";
import { navigateWithTransition } from "@/utils/view-transition";
import { CapVideoPlayer } from "../_components/CapVideoPlayer";
import { isMediaTimeHeld } from "../_components/media-source-refresh";
import { VideoDownloadMenu } from "../_components/VideoDownloadMenu";
import { captureVideoFrameDataUrl } from "../_components/video-frame-thumbnail";
import { TranscriptSidebar } from "./TranscriptSidebar";

const MemoCapVideoPlayer = memo(CapVideoPlayer);
const MemoTranscriptSidebar = memo(TranscriptSidebar);
const useIsomorphicLayoutEffect =
	typeof window !== "undefined" ? useLayoutEffect : useEffect;

type EditableVideo = {
	id: Video.VideoId;
	name: string;
	ownerId: string;
	duration: number;
	width: number | null;
	height: number | null;
	transcriptionStatus: string | null;
};

type DragHandle = "start" | "end";

const MAX_TIMELINE_THUMBNAILS = 48;
const MAX_VISIBLE_THUMBNAIL_GENERATION = 16;
const PREVIEW_CUT_MUTE_LEAD_SECONDS = 0.03;
const TIMELINE_THUMBNAIL_WIDTH = 160;
const TIMELINE_THUMBNAIL_HEIGHT = 90;
const MIN_ZOOM = 1;
const MAX_ZOOM = 12;
const THUMBNAIL_FRAME_BATCH_SIZE = 4;

type TimelineThumbnailFrame = {
	src: string;
	time: number;
};

type TimelineThumbnailRequest = {
	key: string;
	time: number;
};

function getTimePercent(time: number, duration: number) {
	if (duration <= 0) return 0;
	return Math.min(100, Math.max(0, (time / duration) * 100));
}

function clampZoom(value: number) {
	return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, value));
}

function waitForNextFrame() {
	return new Promise<void>((resolve) => {
		requestAnimationFrame(() => resolve());
	});
}

function scheduleIdle(callback: () => void) {
	const idleWindow = window as Window & {
		requestIdleCallback?: (
			callback: () => void,
			options?: { timeout?: number },
		) => number;
		cancelIdleCallback?: (id: number) => void;
	};

	if (idleWindow.requestIdleCallback && idleWindow.cancelIdleCallback) {
		const id = idleWindow.requestIdleCallback(callback, { timeout: 500 });
		return () => idleWindow.cancelIdleCallback?.(id);
	}

	const id = window.setTimeout(callback, 120);
	return () => window.clearTimeout(id);
}

function getTimelineThumbnailTime(
	index: number,
	count: number,
	duration: number,
) {
	if (duration <= 0 || count <= 0) return 0;
	const slotProgress = (index + 0.5) / count;
	return Math.min(Math.max(slotProgress * duration, 0), duration);
}

function getTimelineThumbnailKey(time: number) {
	return `${Math.round(time * 10) / 10}`;
}

function getNearestTimelineFrame(
	frames: TimelineThumbnailFrame[],
	time: number,
) {
	let nearest: TimelineThumbnailFrame | null = null;
	let nearestDistance = Number.POSITIVE_INFINITY;

	for (const frame of frames) {
		const distance = Math.abs(frame.time - time);
		if (distance < nearestDistance) {
			nearest = frame;
			nearestDistance = distance;
		}
	}

	return nearest;
}

function waitForVideoMetadata(video: HTMLVideoElement) {
	if (video.readyState >= 1) return Promise.resolve(true);

	return new Promise<boolean>((resolve) => {
		let timeoutId = 0;
		const settle = (value: boolean) => {
			window.clearTimeout(timeoutId);
			video.removeEventListener("loadedmetadata", handleLoaded);
			video.removeEventListener("error", handleError);
			resolve(value);
		};
		const handleLoaded = () => settle(true);
		const handleError = () => settle(false);

		timeoutId = window.setTimeout(() => settle(false), 5000);
		video.addEventListener("loadedmetadata", handleLoaded);
		video.addEventListener("error", handleError);
	});
}

function seekVideoForThumbnail(video: HTMLVideoElement, time: number) {
	return new Promise<boolean>((resolve) => {
		let timeoutId = 0;
		let frameId = 0;
		const settle = (value: boolean) => {
			window.clearTimeout(timeoutId);
			cancelAnimationFrame(frameId);
			video.removeEventListener("seeked", handleSeeked);
			video.removeEventListener("loadeddata", handleLoadedData);
			video.removeEventListener("error", handleError);
			resolve(value);
		};
		const handleSeeked = () => settle(true);
		const handleLoadedData = () => {
			if (Math.abs(video.currentTime - time) <= 0.08) settle(true);
		};
		const handleError = () => settle(false);

		timeoutId = window.setTimeout(() => settle(false), 3500);
		video.addEventListener("seeked", handleSeeked);
		video.addEventListener("loadeddata", handleLoadedData);
		video.addEventListener("error", handleError);

		try {
			video.currentTime = time;
			if (video.readyState >= 2 && Math.abs(video.currentTime - time) <= 0.08) {
				frameId = requestAnimationFrame(() => settle(true));
			}
		} catch {
			settle(false);
		}
	});
}

function releaseThumbnailVideo(video: HTMLVideoElement | null) {
	if (!video) return;
	video.removeAttribute("src");
	video.load();
}

function getClampedVideoTime(
	time: number,
	video: HTMLVideoElement | null,
	fallbackDuration: number,
) {
	const upper =
		video && Number.isFinite(video.duration)
			? Math.min(video.duration, fallbackDuration)
			: fallbackDuration;
	return Math.min(Math.max(time, 0), upper);
}

function getTimelineSourceTimeFromClientX(
	clientX: number,
	rect: DOMRect,
	state: VideoTimelineState,
) {
	const displayDuration = getTimelineDisplayDuration(state);
	if (displayDuration <= 0 || rect.width <= 0) return 0;
	const x = Math.min(Math.max(clientX - rect.left, 0), rect.width);
	const displayTime = (x / rect.width) * displayDuration;
	return mapTimelineDisplayTimeToSourceTime(state, displayTime);
}

function clampPlayhead(time: number, committedState: VideoTimelineState) {
	return Math.min(
		Math.max(time, committedState.trimStart),
		committedState.trimEnd,
	);
}

function computeOutputPlayhead(
	playhead: number,
	committedState: VideoTimelineState,
	editSpec: VideoEditSpec,
) {
	const time = clampPlayhead(playhead, committedState);
	const mapped = mapSourceTimeToOutputTime(time, editSpec);
	if (mapped !== null) return mapped;
	let cumulative = 0;
	for (const range of editSpec.keepRanges) {
		if (time < range.start) return cumulative;
		if (time <= range.end) return cumulative + (time - range.start);
		cumulative += range.end - range.start;
	}
	return cumulative;
}

function findActiveSegmentId(
	time: number,
	segments: readonly VideoTimelineSegment[],
) {
	if (segments.length <= 1) return null;
	return (
		segments.find(
			(segment) => time >= segment.start - 0.001 && time <= segment.end + 0.001,
		)?.id ?? null
	);
}

function createPlayheadClock() {
	let time = 0;
	const listeners = new Set<() => void>();
	return {
		subscribe(listener: () => void) {
			listeners.add(listener);
			return () => listeners.delete(listener);
		},
		getTime: () => time,
		setTime(next: number) {
			if (time === next) return;
			time = next;
			for (const listener of listeners) listener();
		},
	};
}

function PlayheadClock({
	clock,
	format,
}: {
	clock: ReturnType<typeof createPlayheadClock>;
	format: (seconds: number) => string;
}) {
	const getSnapshot = () => format(clock.getTime());
	return useSyncExternalStore(clock.subscribe, getSnapshot, getSnapshot);
}

function scrollPlayheadIntoView(
	container: HTMLDivElement,
	playheadX: number,
	isPlaying: boolean,
) {
	const visibleStart = container.scrollLeft;
	const visibleEnd = visibleStart + container.clientWidth;
	const padding = 32;
	if (playheadX < visibleStart + padding || playheadX > visibleEnd - padding) {
		container.scrollTo({
			left: Math.max(0, playheadX - container.clientWidth / 2),
			behavior: isPlaying ? "auto" : "smooth",
		});
	}
}

function HeaderIconButton({
	label,
	disabled,
	onClick,
	children,
}: {
	label: string;
	disabled?: boolean;
	onClick: () => void;
	children: React.ReactNode;
}) {
	return (
		<button
			type="button"
			aria-label={label}
			title={label}
			disabled={disabled}
			onClick={onClick}
			className="inline-flex size-9 items-center justify-center rounded-full text-gray-12 transition hover:bg-gray-3 active:bg-gray-4 disabled:pointer-events-none disabled:opacity-30"
		>
			{children}
		</button>
	);
}

function ToolButton({
	active,
	disabled,
	onClick,
	icon,
	label,
	tone = "default",
}: {
	active?: boolean;
	disabled?: boolean;
	onClick: () => void;
	icon: React.ReactNode;
	label: string;
	tone?: "default" | "danger";
}) {
	return (
		<button
			type="button"
			disabled={disabled}
			onClick={onClick}
			className={[
				"inline-flex h-9 items-center gap-1.5 rounded-full px-3.5 text-[13px] font-medium transition",
				active
					? "bg-pink-500 text-white shadow-[0_2px_8px_-2px_rgba(236,72,153,0.6)]"
					: tone === "danger"
						? "text-red-500 hover:bg-red-50 active:bg-red-100"
						: "text-gray-12 hover:bg-gray-3 active:bg-gray-4",
				"disabled:pointer-events-none disabled:opacity-30",
			].join(" ")}
		>
			{icon}
			<span>{label}</span>
		</button>
	);
}

function useThumbnailCount(ref: React.RefObject<HTMLDivElement | null>) {
	const [count, setCount] = useState(8);

	useEffect(() => {
		const node = ref.current;
		if (!node) return;

		const resizeObserver = new ResizeObserver(([entry]) => {
			const width = entry?.contentRect.width ?? 0;
			const nextCount = Math.min(
				MAX_TIMELINE_THUMBNAILS,
				Math.max(6, Math.floor(width / 96)),
			);
			setCount((current) => (current === nextCount ? current : nextCount));
		});

		resizeObserver.observe(node);
		return () => resizeObserver.disconnect();
	}, [ref]);

	return count;
}

function isThumbnailResponse(value: unknown): value is { screen: string } {
	return (
		typeof value === "object" &&
		value !== null &&
		"screen" in value &&
		typeof value.screen === "string"
	);
}

function useTimelineCoverThumbnail(videoId: Video.VideoId) {
	const [thumbnailUrl, setThumbnailUrl] = useState<string | null>(null);

	useEffect(() => {
		const controller = new AbortController();
		setThumbnailUrl(null);
		const timeoutId = window.setTimeout(async () => {
			try {
				const response = await fetch(
					`/api/thumbnail?videoId=${encodeURIComponent(videoId)}`,
					{ signal: controller.signal },
				);
				if (!response.ok) return;
				const body: unknown = await response.json();
				if (!controller.signal.aborted && isThumbnailResponse(body)) {
					setThumbnailUrl(body.screen);
				}
			} catch (error) {
				if (error instanceof DOMException && error.name === "AbortError") {
					return;
				}
			}
		}, 0);

		return () => {
			window.clearTimeout(timeoutId);
			controller.abort();
		};
	}, [videoId]);

	return thumbnailUrl;
}

function useVisibleTimelineThumbnailRange({
	scrollContainerRef,
	timelineRef,
	thumbnailCount,
}: {
	scrollContainerRef: React.RefObject<HTMLDivElement | null>;
	timelineRef: React.RefObject<HTMLDivElement | null>;
	thumbnailCount: number;
}) {
	const [range, setRange] = useState(() => ({
		start: 0,
		end: Math.max(0, Math.min(thumbnailCount - 1, 7)),
	}));

	useEffect(() => {
		const container = scrollContainerRef.current;
		const timeline = timelineRef.current;
		if (!container || !timeline || thumbnailCount <= 0) {
			setRange({ start: 0, end: -1 });
			return;
		}

		let frameId = 0;
		const updateRange = () => {
			cancelAnimationFrame(frameId);
			frameId = requestAnimationFrame(() => {
				const timelineWidth =
					timeline.scrollWidth || timeline.getBoundingClientRect().width;
				const slotWidth = timelineWidth / thumbnailCount;
				if (slotWidth <= 0) {
					setRange({ start: 0, end: -1 });
					return;
				}

				const rawStart = Math.floor(container.scrollLeft / slotWidth) - 1;
				const rawEnd =
					Math.ceil(
						(container.scrollLeft + container.clientWidth) / slotWidth,
					) + 1;
				const start = Math.min(Math.max(rawStart, 0), thumbnailCount - 1);
				const end = Math.min(
					Math.max(rawEnd, start),
					start + MAX_VISIBLE_THUMBNAIL_GENERATION - 1,
					thumbnailCount - 1,
				);

				setRange((current) =>
					current.start === start && current.end === end
						? current
						: { start, end },
				);
			});
		};

		updateRange();
		container.addEventListener("scroll", updateRange, { passive: true });
		const resizeObserver = new ResizeObserver(updateRange);
		resizeObserver.observe(container);
		resizeObserver.observe(timeline);

		return () => {
			cancelAnimationFrame(frameId);
			container.removeEventListener("scroll", updateRange);
			resizeObserver.disconnect();
		};
	}, [scrollContainerRef, thumbnailCount, timelineRef]);

	return range;
}

function useLazyTimelineThumbnails({
	videoSrc,
	sourceDuration,
	thumbnailTimes,
	visibleRange,
	enabled,
}: {
	videoSrc: string;
	sourceDuration: number;
	thumbnailTimes: TimelineThumbnailRequest[];
	visibleRange: { start: number; end: number };
	enabled: boolean;
}) {
	const [frames, setFrames] = useState<Record<string, TimelineThumbnailFrame>>(
		{},
	);
	const processedRef = useRef<Set<string>>(new Set());
	const resetKey = `${videoSrc}:${sourceDuration}`;
	const resetKeyRef = useRef(resetKey);

	useEffect(() => {
		if (resetKeyRef.current === resetKey) return;
		resetKeyRef.current = resetKey;
		processedRef.current = new Set();
		setFrames({});
	}, [resetKey]);

	useEffect(() => {
		if (
			!enabled ||
			!videoSrc ||
			sourceDuration <= 0 ||
			thumbnailTimes.length <= 0 ||
			visibleRange.end < visibleRange.start
		) {
			return;
		}

		const pendingByKey = new Map<string, { time: number }>();
		for (let index = visibleRange.start; index <= visibleRange.end; index++) {
			const thumbnailTime = thumbnailTimes[index];
			if (!thumbnailTime) continue;
			const { key, time } = thumbnailTime;
			if (!processedRef.current.has(key)) {
				pendingByKey.set(key, { time });
			}
		}
		const pending = Array.from(pendingByKey, ([key, value]) => ({
			key,
			time: value.time,
		}));
		if (pending.length === 0) return;

		let cancelled = false;
		let video: HTMLVideoElement | null = null;

		const cancelIdle = scheduleIdle(() => {
			void (async () => {
				video = document.createElement("video");
				video.crossOrigin = "anonymous";
				video.muted = true;
				video.playsInline = true;
				video.preload = "metadata";
				video.src = videoSrc;
				video.load();

				const hasMetadata = await waitForVideoMetadata(video);
				if (cancelled || !hasMetadata) {
					releaseThumbnailVideo(video);
					video = null;
					return;
				}

				const safeSourceDuration = Number.isFinite(video.duration)
					? Math.min(video.duration, sourceDuration)
					: sourceDuration;
				let frameBatch: Record<string, TimelineThumbnailFrame> = {};
				let frameBatchSize = 0;
				const flushFrameBatch = () => {
					if (frameBatchSize === 0) return;
					const nextBatch = frameBatch;
					frameBatch = {};
					frameBatchSize = 0;
					setFrames((current) => {
						let changed = false;
						const nextFrames = { ...current };
						for (const [key, frame] of Object.entries(nextBatch)) {
							if (nextFrames[key]?.src === frame.src) continue;
							nextFrames[key] = frame;
							changed = true;
						}
						return changed ? nextFrames : current;
					});
				};

				for (const item of pending) {
					if (cancelled) break;
					const time = Math.min(item.time, safeSourceDuration);
					const seeked = await seekVideoForThumbnail(video, time);
					if (cancelled) break;

					processedRef.current.add(item.key);
					if (seeked) {
						const frame = captureVideoFrameDataUrl({
							video,
							width: TIMELINE_THUMBNAIL_WIDTH,
							height: TIMELINE_THUMBNAIL_HEIGHT,
							quality: 0.55,
						});
						if (frame) {
							frameBatch[item.key] = { src: frame, time };
							frameBatchSize += 1;
							if (frameBatchSize >= THUMBNAIL_FRAME_BATCH_SIZE) {
								flushFrameBatch();
							}
						}
					}

					await waitForNextFrame();
				}

				if (!cancelled) {
					flushFrameBatch();
				}

				releaseThumbnailVideo(video);
				video = null;
			})();
		});

		return () => {
			cancelled = true;
			cancelIdle();
			releaseThumbnailVideo(video);
			video = null;
		};
	}, [
		enabled,
		sourceDuration,
		thumbnailTimes,
		videoSrc,
		visibleRange.end,
		visibleRange.start,
	]);

	return frames;
}

export function EditVideoClient({
	video,
	hasExistingEdits,
}: {
	video: EditableVideo;
	hasExistingEdits: boolean;
}) {
	const router = useRouter();
	const videoRef = useRef<HTMLVideoElement | null>(null);
	const timelineRef = useRef<HTMLDivElement | null>(null);
	const scrollContainerRef = useRef<HTMLDivElement | null>(null);
	const playheadOverlayRef = useRef<HTMLDivElement | null>(null);
	const dragDraftRef = useRef<VideoTimelineState | null>(null);
	// While trimming a clip edge we scrub the <video> to preview the edge frame
	// but deliberately leave the timeline cursor where the user paused it.
	const previewWithoutPlayheadRef = useRef(false);
	const playheadRef = useRef(0);
	const pendingPlayheadRef = useRef<number | null>(null);
	const playheadFrameRef = useRef(0);
	const pendingVideoSeekRef = useRef<number | null>(null);
	const videoSeekFrameRef = useRef(0);
	const thumbnailCount = useThumbnailCount(timelineRef);
	const draftStorageKey = useMemo(
		() => getTimelineDraftKey(video.id),
		[video.id],
	);
	const initialState = useMemo(
		() => createTimelineState(video.duration),
		[video.duration],
	);
	const [history, setHistory] = useState<TimelineHistory>(() =>
		createTimelineHistory(initialState),
	);
	const [hydratedDraftKey, setHydratedDraftKey] = useState<string | null>(null);
	const [draftState, setDraftState] = useState<VideoTimelineState | null>(null);
	const [activeHandle, setActiveHandle] = useState<DragHandle | null>(null);
	const [playheadClock] = useState(createPlayheadClock);
	const [activeSegmentId, setActiveSegmentId] = useState<string | null>(null);
	const activeSegmentIdRef = useRef<string | null>(null);
	const [isPlaying, setIsPlaying] = useState(false);
	const [zoom, setZoom] = useState(1);
	const [isSaving, setIsSaving] = useState(false);
	const [isRestoring, setIsRestoring] = useState(false);
	const [showRestoreConfirm, setShowRestoreConfirm] = useState(false);
	const committedState = history.entries[history.index] ?? initialState;
	const state = draftState ?? committedState;
	const editSpec = useMemo(() => getTimelineEditSpec(state), [state]);
	const initialEditSpec = useMemo(
		() => getTimelineEditSpec(initialState),
		[initialState],
	);
	const hasTimelineChanges = useMemo(
		() => !areEditSpecsEquivalent(initialEditSpec, editSpec),
		[editSpec, initialEditSpec],
	);
	const hasDraftChanges = useMemo(
		() => !areTimelineStatesEquivalent(initialState, committedState),
		[committedState, initialState],
	);
	const keepRanges = useMemo(() => getTimelineKeepRanges(state), [state]);
	const segments = useMemo(() => getTimelineSegments(state), [state]);
	const visibleSegments = useMemo(
		() => segments.filter((segment) => !segment.deleted),
		[segments],
	);
	const timelineDisplayDuration = useMemo(
		() => getTimelineDisplayDuration(state),
		[state],
	);
	const timelineDisplaySegments = useMemo(
		() => getTimelineDisplaySegments(state),
		[state],
	);
	const timelineDisplaySplitPoints = useMemo(
		() => getTimelineDisplaySplitPoints(state),
		[state],
	);
	const playbackSrc = `/api/playlist?userId=${video.ownerId}&videoId=${video.id}&videoType=mp4`;
	const timelineThumbnailUrl = useTimelineCoverThumbnail(video.id);
	const visibleThumbnailRange = useVisibleTimelineThumbnailRange({
		scrollContainerRef,
		timelineRef,
		thumbnailCount,
	});
	const thumbnailTimes = useMemo(
		() =>
			Array.from({ length: thumbnailCount }, (_, index) => {
				const displayTime = getTimelineThumbnailTime(
					index,
					thumbnailCount,
					timelineDisplayDuration,
				);
				const time = mapTimelineDisplayTimeToSourceTime(state, displayTime);
				return {
					key: getTimelineThumbnailKey(time),
					time,
				};
			}),
		[thumbnailCount, state, timelineDisplayDuration],
	);
	const timelineFrames = useLazyTimelineThumbnails({
		videoSrc: playbackSrc,
		sourceDuration: video.duration,
		thumbnailTimes,
		visibleRange: visibleThumbnailRange,
		enabled: !isPlaying && activeHandle === null && draftState === null,
	});
	const timelineFrameList = useMemo(
		() => Object.values(timelineFrames),
		[timelineFrames],
	);
	const thumbnailSlots = useMemo(
		() =>
			thumbnailTimes.map(({ key, time }, index) => {
				const exactFrame = timelineFrames[key];
				const frame =
					exactFrame ?? getNearestTimelineFrame(timelineFrameList, time);
				return {
					key: `thumb-${index}`,
					src: frame?.src ?? timelineThumbnailUrl,
				};
			}),
		[thumbnailTimes, timelineFrameList, timelineFrames, timelineThumbnailUrl],
	);
	const canUndo = history.index > 0;
	const canRedo = history.index < history.entries.length - 1;
	const visibleSegmentCount = timelineDisplaySegments.length;
	const trimStartDisplayTime = mapTimelineSourceTimeToDisplayTime(
		state,
		state.trimStart,
	);
	const trimEndDisplayTime = mapTimelineSourceTimeToDisplayTime(
		state,
		state.trimEnd,
	);
	const trimStartPct = getTimePercent(
		trimStartDisplayTime,
		timelineDisplayDuration,
	);
	const trimEndPct = getTimePercent(
		trimEndDisplayTime,
		timelineDisplayDuration,
	);
	const isTrimming = activeHandle !== null || draftState !== null;
	const outputDuration = useMemo(
		() => getEditSpecOutputDuration(editSpec),
		[editSpec],
	);
	const stateRef = useRef(state);
	const committedStateRef = useRef(committedState);
	const editSpecRef = useRef(editSpec);
	const visibleSegmentsRef = useRef(visibleSegments);
	const timelineDisplayDurationRef = useRef(timelineDisplayDuration);
	const timelineDisplaySplitPointsRef = useRef(timelineDisplaySplitPoints);
	const zoomRef = useRef(zoom);
	const isPlayingRef = useRef(isPlaying);
	const isTrimmingRef = useRef(isTrimming);

	const updatePlayheadOverlay = useCallback((follow = false) => {
		const container = scrollContainerRef.current;
		const overlay = playheadOverlayRef.current;
		if (!container || !overlay) return;
		const displayTime = mapTimelineSourceTimeToDisplayTime(
			stateRef.current,
			clampPlayhead(playheadRef.current, committedStateRef.current),
		);
		const duration = timelineDisplayDurationRef.current;
		const playheadX =
			duration > 0 ? (displayTime / duration) * container.scrollWidth : 0;
		if (follow && zoomRef.current > 1 && !isTrimmingRef.current) {
			scrollPlayheadIntoView(container, playheadX, isPlayingRef.current);
		}
		const x = playheadX - container.scrollLeft;
		overlay.style.transform = `translate3d(${x}px, 0, 0) translateX(-50%)`;
	}, []);

	const refreshPlayhead = useCallback(() => {
		const time = playheadRef.current;
		updatePlayheadOverlay(true);
		playheadClock.setTime(
			computeOutputPlayhead(
				time,
				committedStateRef.current,
				editSpecRef.current,
			),
		);
		const id = findActiveSegmentId(time, visibleSegmentsRef.current);
		if (id !== activeSegmentIdRef.current) {
			activeSegmentIdRef.current = id;
			setActiveSegmentId(id);
		}
	}, [playheadClock, updatePlayheadOverlay]);

	const setPlayhead = useCallback(
		(time: number) => {
			if (playheadRef.current === time) return;
			playheadRef.current = time;
			refreshPlayhead();
		},
		[refreshPlayhead],
	);

	useIsomorphicLayoutEffect(() => {
		stateRef.current = state;
		committedStateRef.current = committedState;
		editSpecRef.current = editSpec;
		visibleSegmentsRef.current = visibleSegments;
		timelineDisplayDurationRef.current = timelineDisplayDuration;
		timelineDisplaySplitPointsRef.current = timelineDisplaySplitPoints;
		zoomRef.current = zoom;
		isPlayingRef.current = isPlaying;
		isTrimmingRef.current = isTrimming;
		refreshPlayhead();
	}, [
		state,
		committedState,
		editSpec,
		visibleSegments,
		timelineDisplayDuration,
		timelineDisplaySplitPoints,
		zoom,
		isPlaying,
		isTrimming,
		refreshPlayhead,
	]);

	useEffect(() => {
		const draftStorage = getTimelineDraftStorage();
		const restoredState = draftStorage
			? readTimelineDraft(draftStorage, draftStorageKey, video.duration)
			: null;
		const nextState = restoredState ?? initialState;
		setDraftState(null);
		dragDraftRef.current = null;
		setHistory(createTimelineHistory(nextState));
		setPlayhead(nextState.trimStart);
		setHydratedDraftKey(draftStorageKey);
	}, [draftStorageKey, initialState, setPlayhead, video.duration]);

	useEffect(() => {
		if (hydratedDraftKey !== draftStorageKey) return;
		const draftStorage = getTimelineDraftStorage();
		if (!draftStorage) return;
		if (hasDraftChanges) {
			writeTimelineDraft(
				draftStorage,
				draftStorageKey,
				video.duration,
				committedState,
			);
			return;
		}
		clearTimelineDraft(draftStorage, draftStorageKey);
	}, [
		committedState,
		draftStorageKey,
		hasDraftChanges,
		hydratedDraftKey,
		video.duration,
	]);

	const setPlayheadOnFrame = useCallback(
		(time: number, immediate = false) => {
			if (immediate) {
				if (playheadFrameRef.current !== 0) {
					cancelAnimationFrame(playheadFrameRef.current);
					playheadFrameRef.current = 0;
				}
				pendingPlayheadRef.current = null;
				setPlayhead(time);
				return;
			}

			pendingPlayheadRef.current = time;
			if (playheadFrameRef.current !== 0) return;

			playheadFrameRef.current = requestAnimationFrame(() => {
				playheadFrameRef.current = 0;
				const nextTime = pendingPlayheadRef.current;
				pendingPlayheadRef.current = null;
				if (nextTime !== null) setPlayhead(nextTime);
			});
		},
		[setPlayhead],
	);

	const setVideoTimeOnFrame = useCallback((time: number, immediate = false) => {
		const applySeek = () => {
			const videoElement = videoRef.current;
			const nextTime = pendingVideoSeekRef.current;
			pendingVideoSeekRef.current = null;
			if (!videoElement || nextTime === null) return;
			if (Math.abs(videoElement.currentTime - nextTime) > 0.01) {
				videoElement.currentTime = nextTime;
			}
		};

		pendingVideoSeekRef.current = time;

		if (immediate) {
			if (videoSeekFrameRef.current !== 0) {
				cancelAnimationFrame(videoSeekFrameRef.current);
				videoSeekFrameRef.current = 0;
			}
			applySeek();
			return;
		}

		if (videoSeekFrameRef.current !== 0) return;

		videoSeekFrameRef.current = requestAnimationFrame(() => {
			videoSeekFrameRef.current = 0;
			applySeek();
		});
	}, []);

	useEffect(
		() => () => {
			if (playheadFrameRef.current !== 0) {
				cancelAnimationFrame(playheadFrameRef.current);
			}
			if (videoSeekFrameRef.current !== 0) {
				cancelAnimationFrame(videoSeekFrameRef.current);
			}
		},
		[],
	);

	const commitState = useCallback((nextState: VideoTimelineState) => {
		setDraftState(null);
		dragDraftRef.current = null;
		setHistory((currentHistory) =>
			pushTimelineHistory(currentHistory, nextState),
		);
	}, []);

	const handleUndo = useCallback(() => {
		setDraftState(null);
		setHistory(undoTimelineHistory);
	}, []);

	const handleRedo = useCallback(() => {
		setDraftState(null);
		setHistory(redoTimelineHistory);
	}, []);

	const handleTranscriptDelete = useCallback(
		(ranges: { start: number; end: number }[]) => {
			const nextState = deleteTimelineRanges(stateRef.current, ranges);
			const nextEditSpec = getTimelineEditSpec(nextState);
			const nextPlayableTime =
				findNextPlayableTime(playheadRef.current, nextEditSpec) ??
				nextEditSpec.keepRanges.at(-1)?.end ??
				0;
			commitState(nextState);
			setPlayheadOnFrame(nextPlayableTime, true);
			setVideoTimeOnFrame(nextPlayableTime, true);
			return nextEditSpec.keepRanges;
		},
		[commitState, setPlayheadOnFrame, setVideoTimeOnFrame],
	);

	// Loom-style: cut the clip at the current playhead into two independent clips.
	const handleSplit = useCallback(() => {
		commitState(splitTimelineAt(stateRef.current, playheadRef.current));
	}, [commitState]);

	const removeSplitAtIndex = useCallback(
		(index: number) => {
			commitState(removeTimelineDisplaySplitPoint(stateRef.current, index));
		},
		[commitState],
	);

	const canDeleteSegment = activeSegmentId !== null && visibleSegmentCount > 1;

	const handleDelete = useCallback(() => {
		const id = findActiveSegmentId(
			playheadRef.current,
			visibleSegmentsRef.current,
		);
		if (id === null) return;
		const withSelection = selectTimelineSegment(stateRef.current, id);
		commitState(deleteSelectedTimelineSegment(withSelection));
	}, [commitState]);

	const handleBackspace = useCallback(() => {
		const SPLIT_SNAP = 0.25;
		const playhead = playheadRef.current;
		const splitAtPlayheadIndex =
			timelineDisplaySplitPointsRef.current.findIndex((splitPoint) =>
				splitPoint.sourceTimes.some(
					(sourceTime) => Math.abs(sourceTime - playhead) <= SPLIT_SNAP,
				),
			);
		if (splitAtPlayheadIndex !== -1) {
			commitState(
				removeTimelineDisplaySplitPoint(stateRef.current, splitAtPlayheadIndex),
			);
			return;
		}
		handleDelete();
	}, [commitState, handleDelete]);

	const handleDone = useCallback(async () => {
		if (isSaving) return;
		const draftStorage = getTimelineDraftStorage();
		if (!hasTimelineChanges) {
			if (draftStorage) clearTimelineDraft(draftStorage, draftStorageKey);
			router.push(`/s/${video.id}`);
			return;
		}
		setIsSaving(true);
		try {
			await saveVideoEdits(video.id, editSpec);
			if (draftStorage) clearTimelineDraft(draftStorage, draftStorageKey);
			router.push(`/s/${video.id}`);
			router.refresh();
		} catch (error) {
			toast.error(getClientErrorMessage(error, "Failed to start video edit"));
			setIsSaving(false);
		}
	}, [
		draftStorageKey,
		editSpec,
		hasTimelineChanges,
		isSaving,
		router,
		video.id,
	]);

	const handleCancel = useCallback(() => {
		const draftStorage = getTimelineDraftStorage();
		if (draftStorage) clearTimelineDraft(draftStorage, draftStorageKey);
		navigateWithTransition("edit-exit", () => router.push(`/s/${video.id}`));
	}, [draftStorageKey, router, video.id]);

	const resetTimeline = useCallback(() => {
		const draftStorage = getTimelineDraftStorage();
		setDraftState(null);
		dragDraftRef.current = null;
		setHistory(createTimelineHistory(initialState));
		setPlayhead(initialState.trimStart);
		if (draftStorage) clearTimelineDraft(draftStorage, draftStorageKey);
	}, [draftStorageKey, initialState, setPlayhead]);

	const canRestore = hasExistingEdits || hasTimelineChanges;

	const handleRestore = useCallback(async () => {
		if (isRestoring || isSaving) return;

		if (!hasExistingEdits) {
			resetTimeline();
			setShowRestoreConfirm(false);
			return;
		}

		setIsRestoring(true);
		try {
			await restoreVideoToOriginal(video.id);
			resetTimeline();
			setShowRestoreConfirm(false);
			router.push(`/s/${video.id}`);
			router.refresh();
		} catch (error) {
			toast.error(getClientErrorMessage(error, "Failed to restore video"));
			setIsRestoring(false);
		}
	}, [
		hasExistingEdits,
		isRestoring,
		isSaving,
		resetTimeline,
		router,
		video.id,
	]);

	const seekTo = useCallback(
		(time: number, immediate = false) => {
			const { trimStart, trimEnd } = stateRef.current;
			const trimmedTime = Math.min(Math.max(time, trimStart), trimEnd);
			const clamped = getClampedVideoTime(
				trimmedTime,
				videoRef.current,
				trimEnd,
			);
			setVideoTimeOnFrame(Math.max(clamped, trimStart), immediate);
			setPlayheadOnFrame(Math.max(clamped, trimStart), immediate);
		},
		[setPlayheadOnFrame, setVideoTimeOnFrame],
	);

	const togglePlayPause = useCallback(() => {
		const videoElement = videoRef.current;
		if (!videoElement) return;
		if (videoElement.paused) {
			void videoElement.play();
		} else {
			videoElement.pause();
		}
	}, []);

	const restoreCursorToPlayable = useCallback(
		(time: number, finalState: VideoTimelineState) => {
			const spec = getTimelineEditSpec(finalState);
			if (spec.keepRanges.length === 0) return;
			const target =
				findNextPlayableTime(time, spec) ??
				spec.keepRanges[spec.keepRanges.length - 1]?.end ??
				spec.keepRanges[0]?.start ??
				0;
			setVideoTimeOnFrame(target, true);
			setPlayheadOnFrame(target, true);
		},
		[setPlayheadOnFrame, setVideoTimeOnFrame],
	);

	const startClipEdgeDrag = useCallback(
		(
			clipId: string,
			edge: DragHandle,
			isOuter: boolean,
			event: React.PointerEvent<HTMLButtonElement>,
		) => {
			event.preventDefault();
			event.stopPropagation();
			const timeline = timelineRef.current;
			if (!timeline) return;

			if (isOuter) setActiveHandle(edge);
			const baseState = stateRef.current;
			const rect = timeline.getBoundingClientRect();
			const restorePlayhead = playheadRef.current;
			previewWithoutPlayheadRef.current = true;
			let draftFrameId = 0;
			let pendingClientX = event.clientX;
			const getTimeFromClientX = (clientX: number) =>
				getTimelineSourceTimeFromClientX(clientX, rect, baseState);
			const updateDraft = (clientX: number) => {
				const time = getTimeFromClientX(clientX);
				const nextState = trimTimelineClipEdge(baseState, clipId, edge, time);
				dragDraftRef.current = nextState;
				setDraftState(nextState);
				// Preview the frame at the trimmed edge, but leave the cursor put.
				const clamped = getClampedVideoTime(
					time,
					videoRef.current,
					baseState.duration,
				);
				setVideoTimeOnFrame(clamped);
			};
			const scheduleDraftUpdate = (clientX: number) => {
				pendingClientX = clientX;
				if (draftFrameId !== 0) return;
				draftFrameId = requestAnimationFrame(() => {
					draftFrameId = 0;
					updateDraft(pendingClientX);
				});
			};
			const handlePointerMove = (moveEvent: PointerEvent) => {
				scheduleDraftUpdate(moveEvent.clientX);
			};
			const handlePointerUp = (upEvent: PointerEvent) => {
				window.removeEventListener("pointermove", handlePointerMove);
				window.removeEventListener("pointerup", handlePointerUp);
				window.removeEventListener("pointercancel", handlePointerUp);
				if (draftFrameId !== 0) {
					cancelAnimationFrame(draftFrameId);
					draftFrameId = 0;
				}
				updateDraft(upEvent.clientX);
				previewWithoutPlayheadRef.current = false;
				setActiveHandle(null);
				const nextState = dragDraftRef.current;
				if (nextState) commitState(nextState);
				// Snap the cursor back to where the user paused, clamped into the
				// surviving footage so playback resumes from there.
				restoreCursorToPlayable(restorePlayhead, nextState ?? baseState);
			};

			updateDraft(event.clientX);
			window.addEventListener("pointermove", handlePointerMove);
			window.addEventListener("pointerup", handlePointerUp, { once: true });
			// pointercancel (touch interrupted, OS takeover) must run the same
			// teardown, else previewWithoutPlayheadRef stays true and the cursor
			// freezes for the rest of the session.
			window.addEventListener("pointercancel", handlePointerUp, { once: true });
		},
		[commitState, restoreCursorToPlayable, setVideoTimeOnFrame],
	);

	const updateZoomAround = useCallback(
		(nextZoom: number, anchorClientX?: number) => {
			const container = scrollContainerRef.current;
			const clamped = clampZoom(nextZoom);
			if (!container) {
				setZoom(clamped);
				return;
			}
			const rect = container.getBoundingClientRect();
			const anchor =
				anchorClientX !== undefined
					? Math.min(Math.max(anchorClientX - rect.left, 0), rect.width)
					: rect.width / 2;
			const fraction =
				container.scrollWidth > 0
					? (container.scrollLeft + anchor) / container.scrollWidth
					: 0;

			setZoom(clamped);

			requestAnimationFrame(() => {
				const node = scrollContainerRef.current;
				if (!node) return;
				const newScrollWidth = node.scrollWidth;
				const newPosition = fraction * newScrollWidth;
				node.scrollLeft = newPosition - anchor;
			});
		},
		[],
	);

	const handleTimelinePointerDown = useCallback(
		(event: React.PointerEvent<HTMLDivElement>) => {
			if (event.button !== 0) return;
			const target = event.target as HTMLElement;
			if (target.closest("[data-trim-handle]")) return;

			const timeline = timelineRef.current;
			if (!timeline) return;
			const rect = timeline.getBoundingClientRect();
			if (rect.width <= 0) return;

			const computeTime = (clientX: number) =>
				getTimelineSourceTimeFromClientX(clientX, rect, stateRef.current);

			const time = computeTime(event.clientX);

			seekTo(time, true);
			let lastTime = time;

			const handleMove = (moveEvent: PointerEvent) => {
				lastTime = computeTime(moveEvent.clientX);
				seekTo(lastTime);
			};
			const handleUp = (upEvent: PointerEvent) => {
				window.removeEventListener("pointermove", handleMove);
				window.removeEventListener("pointerup", handleUp);
				lastTime = computeTime(upEvent.clientX);
				seekTo(lastTime, true);
			};
			window.addEventListener("pointermove", handleMove);
			window.addEventListener("pointerup", handleUp, { once: true });
		},
		[seekTo],
	);

	useEffect(() => {
		let frameId = 0;
		let playbackFrameId = 0;
		let detachVideoListeners: (() => void) | null = null;

		const attachVideoListeners = () => {
			const videoElement = videoRef.current;
			if (!videoElement) {
				frameId = requestAnimationFrame(attachVideoListeners);
				return;
			}

			let restoreAudioAfterCut = false;
			const muteForCut = () => {
				if (restoreAudioAfterCut || videoElement.muted) return;
				restoreAudioAfterCut = true;
				videoElement.muted = true;
			};
			const restoreCutAudio = () => {
				if (!restoreAudioAfterCut) return;
				restoreAudioAfterCut = false;
				videoElement.muted = false;
			};
			const syncPlayhead = (updatePlayhead: boolean) => {
				if (isMediaTimeHeld(videoElement)) return;
				if (previewWithoutPlayheadRef.current) {
					// Trimming a clip edge: scrub the preview but keep the cursor put.
					return;
				}
				if (dragDraftRef.current !== null) {
					if (updatePlayhead) {
						setPlayheadOnFrame(videoElement.currentTime, true);
					}
					return;
				}
				const currentTime = videoElement.currentTime;
				const playableRangeIndex = findPlayableRangeIndex(
					currentTime,
					keepRanges,
				);
				const playableRange = keepRanges[playableRangeIndex];
				if (
					!videoElement.paused &&
					playableRange &&
					playableRangeIndex < keepRanges.length - 1 &&
					playableRange.end - currentTime <= PREVIEW_CUT_MUTE_LEAD_SECONDS
				) {
					muteForCut();
				} else if (playableRange && !videoElement.seeking) {
					restoreCutAudio();
				}
				const nextTime =
					playableRangeIndex >= 0
						? currentTime
						: findNextPlayableTimeInRanges(currentTime, keepRanges);

				if (nextTime === null) {
					videoElement.pause();
					videoElement.currentTime = keepRanges[0]?.start ?? 0;
					setPlayheadOnFrame(videoElement.currentTime, true);
					return;
				}

				if (Math.abs(nextTime - currentTime) > 0.04) {
					muteForCut();
					videoElement.currentTime = nextTime;
					setPlayheadOnFrame(nextTime, true);
					return;
				}

				if (updatePlayhead) {
					setPlayheadOnFrame(currentTime, true);
				}
			};
			const handleMediaTimeChange = () => syncPlayhead(true);

			const stopPlaybackFrames = () => {
				cancelAnimationFrame(playbackFrameId);
				playbackFrameId = 0;
			};
			const followPlayback = () => {
				playbackFrameId = 0;
				syncPlayhead(false);
				if (!videoElement.paused && !videoElement.ended) {
					playbackFrameId = requestAnimationFrame(followPlayback);
				}
			};
			const handlePlay = () => {
				setIsPlaying(true);
				stopPlaybackFrames();
				playbackFrameId = requestAnimationFrame(followPlayback);
			};
			const handlePause = () => {
				stopPlaybackFrames();
				setIsPlaying(false);
				if (!videoElement.seeking) {
					restoreCutAudio();
				}
				syncPlayhead(true);
			};
			const handleSeeked = () => {
				restoreCutAudio();
				syncPlayhead(true);
			};

			videoElement.addEventListener("timeupdate", handleMediaTimeChange);
			videoElement.addEventListener("seeking", handleMediaTimeChange);
			videoElement.addEventListener("seeked", handleSeeked);
			videoElement.addEventListener("loadedmetadata", handleMediaTimeChange);
			videoElement.addEventListener("play", handlePlay);
			videoElement.addEventListener("pause", handlePause);
			syncPlayhead(true);
			if (videoElement.paused) {
				setIsPlaying(false);
			} else {
				handlePlay();
			}

			detachVideoListeners = () => {
				stopPlaybackFrames();
				videoElement.removeEventListener("timeupdate", handleMediaTimeChange);
				videoElement.removeEventListener("seeking", handleMediaTimeChange);
				videoElement.removeEventListener("seeked", handleSeeked);
				videoElement.removeEventListener(
					"loadedmetadata",
					handleMediaTimeChange,
				);
				videoElement.removeEventListener("play", handlePlay);
				videoElement.removeEventListener("pause", handlePause);
				restoreCutAudio();
			};
		};

		attachVideoListeners();

		return () => {
			cancelAnimationFrame(frameId);
			detachVideoListeners?.();
		};
	}, [keepRanges, setPlayheadOnFrame]);

	useEffect(() => {
		const videoElement = videoRef.current;
		if (!videoElement) return;
		const nextTime = findNextPlayableTime(videoElement.currentTime, editSpec);
		if (
			nextTime !== null &&
			Math.abs(nextTime - videoElement.currentTime) > 0.04
		) {
			videoElement.currentTime = nextTime;
		}
	}, [editSpec]);

	useEffect(() => {
		const container = scrollContainerRef.current;
		if (!container) return;
		const handleWheel = (event: WheelEvent) => {
			if (!event.ctrlKey && !event.metaKey) return;
			event.preventDefault();
			const direction = event.deltaY > 0 ? -1 : 1;
			const factor =
				1 + direction * Math.min(Math.abs(event.deltaY) / 120, 1) * 0.25;
			updateZoomAround(zoomRef.current * factor, event.clientX);
		};
		container.addEventListener("wheel", handleWheel, { passive: false });
		return () => container.removeEventListener("wheel", handleWheel);
	}, [updateZoomAround]);

	useEffect(() => {
		const container = scrollContainerRef.current;
		if (!container) return;
		let frameId = 0;
		const onScroll = () => {
			cancelAnimationFrame(frameId);
			frameId = requestAnimationFrame(() => updatePlayheadOverlay());
		};
		container.addEventListener("scroll", onScroll, { passive: true });
		const resizeObserver = new ResizeObserver(onScroll);
		resizeObserver.observe(container);
		return () => {
			cancelAnimationFrame(frameId);
			container.removeEventListener("scroll", onScroll);
			resizeObserver.disconnect();
		};
	}, [updatePlayheadOverlay]);

	useEffect(() => {
		const isFormTarget = (event: KeyboardEvent) => {
			const target = event.target as HTMLElement | null;
			return (
				target?.tagName === "INPUT" ||
				target?.tagName === "TEXTAREA" ||
				target?.isContentEditable === true
			);
		};

		const handleKeyDown = (event: KeyboardEvent) => {
			if (isFormTarget(event)) return;
			const isMeta = event.metaKey || event.ctrlKey;

			if (event.key === " ") {
				event.preventDefault();
				togglePlayPause();
				return;
			}

			if (event.key === "Backspace" || event.key === "Delete") {
				event.preventDefault();
				handleBackspace();
				return;
			}

			if (event.key.toLowerCase() === "s" && !isMeta) {
				event.preventDefault();
				if (!event.repeat) handleSplit();
				return;
			}

			if (event.key === "ArrowLeft") {
				event.preventDefault();
				const step = event.shiftKey ? 1 : 0.1;
				seekTo(playheadRef.current - step, true);
				return;
			}

			if (event.key === "ArrowRight") {
				event.preventDefault();
				const step = event.shiftKey ? 1 : 0.1;
				seekTo(playheadRef.current + step, true);
				return;
			}

			if (isMeta && event.key.toLowerCase() === "z") {
				event.preventDefault();
				if (event.shiftKey) {
					handleRedo();
				} else {
					handleUndo();
				}
				return;
			}

			if (event.key === "+" || event.key === "=") {
				event.preventDefault();
				updateZoomAround(zoomRef.current * 1.25);
				return;
			}

			if (event.key === "-" || event.key === "_") {
				event.preventDefault();
				updateZoomAround(zoomRef.current / 1.25);
				return;
			}

			if (event.key === "0") {
				event.preventDefault();
				updateZoomAround(1);
				return;
			}
		};

		window.addEventListener("keydown", handleKeyDown);
		return () => {
			window.removeEventListener("keydown", handleKeyDown);
		};
	}, [
		handleBackspace,
		handleRedo,
		handleSplit,
		handleUndo,
		seekTo,
		togglePlayPause,
		updateZoomAround,
	]);

	return (
		<div className="flex min-h-screen flex-col bg-gray-1 text-gray-12">
			<header className="sticky top-0 z-30 border-b border-gray-4 bg-white/85 backdrop-blur">
				<div className="mx-auto flex h-14 w-full max-w-[1500px] items-center justify-between gap-2 px-3 sm:h-16 sm:px-5">
					<div className="flex items-center gap-1.5">
						<button
							type="button"
							onClick={handleCancel}
							className="inline-flex h-9 items-center rounded-full bg-gray-3 px-4 text-[14px] font-medium text-gray-12 shadow-[inset_0_1px_0_rgba(255,255,255,0.6),inset_0_-1px_0_rgba(0,0,0,0.02)] ring-1 ring-gray-5 transition hover:bg-gray-4 active:bg-gray-5"
						>
							Cancel
						</button>
						<button
							type="button"
							aria-label="Restore original"
							title="Restore original"
							disabled={!canRestore || isSaving || isRestoring}
							onClick={() => setShowRestoreConfirm(true)}
							className="inline-flex h-9 items-center gap-1.5 rounded-full px-2.5 text-[13px] font-medium text-gray-11 transition hover:bg-gray-3 hover:text-gray-12 active:bg-gray-4 disabled:pointer-events-none disabled:opacity-30 sm:px-3"
						>
							<RotateCcw className="size-4" aria-hidden />
							<span className="hidden sm:inline">Restore</span>
						</button>
						<VideoDownloadMenu
							videoId={video.id}
							hasEdits={hasExistingEdits}
							align="start"
						/>
					</div>
					<div className="min-w-0 flex-1 px-2 text-center">
						<h1 className="truncate text-[15px] font-semibold text-gray-12">
							{video.name}
						</h1>
					</div>
					<div className="flex items-center gap-1">
						<HeaderIconButton
							label="Undo"
							disabled={!canUndo}
							onClick={handleUndo}
						>
							<Undo2 className="size-[18px]" />
						</HeaderIconButton>
						<HeaderIconButton
							label="Redo"
							disabled={!canRedo}
							onClick={handleRedo}
						>
							<Redo2 className="size-[18px]" />
						</HeaderIconButton>
						<Button
							variant="blue"
							size="sm"
							spinner={isSaving}
							disabled={isSaving || isRestoring || keepRanges.length === 0}
							onClick={handleDone}
							className="ml-1"
						>
							{isSaving ? "Saving" : "Done"}
						</Button>
					</div>
				</div>
			</header>

			<main
				className={[
					"mx-auto flex w-full flex-1 flex-col px-3 pt-3 pb-4 sm:px-5 sm:pt-4 sm:pb-5",
					video.transcriptionStatus === "COMPLETE"
						? "max-w-[1500px] xl:pr-[400px]"
						: "max-w-6xl",
				].join(" ")}
			>
				<section className="flex min-h-0 flex-1 items-center justify-center">
					<div
						className="relative max-h-full max-w-full overflow-hidden rounded-xl bg-black ring-1 ring-gray-5 [&_[data-slot=media-player-controls]]:!hidden"
						style={{
							aspectRatio:
								video.width && video.height
									? `${video.width} / ${video.height}`
									: "16 / 9",
							width:
								video.width && video.height
									? `min(100%, calc(65vh * ${video.width} / ${video.height}))`
									: "100%",
							viewTransitionName: "cap-edit-video",
							boxShadow: [
								"0 1px 2px rgba(15,23,42,0.05)",
								"0 4px 12px -2px rgba(15,23,42,0.08)",
								"0 24px 48px -12px rgba(15,23,42,0.10)",
							].join(", "),
						}}
					>
						<MemoCapVideoPlayer
							videoSrc={playbackSrc}
							videoId={video.id}
							chaptersSrc=""
							captionsSrc=""
							disableCaptions
							videoRef={videoRef}
							mediaPlayerClassName="h-full w-full"
							enableCrossOrigin
							hasActiveUpload={false}
							disableCommentStamps
							disableReactionStamps
							disablePreviewGif
							disablePlaybackSpeedDial
							duration={video.duration}
							showFloatingVolumeControl
						/>
					</div>
				</section>

				<div className="relative mt-11 flex items-center gap-2.5 sm:mt-12 sm:gap-3">
					<button
						type="button"
						aria-label={isPlaying ? "Pause" : "Play"}
						onClick={togglePlayPause}
						style={{
							boxShadow: [
								"inset 0 1px 0 rgba(255,255,255,0.16)",
								"0 1px 2px rgba(15,23,42,0.10)",
								"0 8px 20px -4px rgba(15,23,42,0.25)",
								"0 16px 32px -10px rgba(15,23,42,0.20)",
							].join(", "),
						}}
						className="flex h-16 w-14 shrink-0 items-center justify-center rounded-lg bg-gray-12 text-white ring-1 ring-gray-12 transition hover:bg-gray-11 active:bg-gray-10 sm:w-16"
					>
						{isPlaying ? (
							<Pause className="size-5" strokeWidth={2.5} aria-hidden />
						) : (
							<Play
								className="size-5 translate-x-0.5"
								strokeWidth={2.5}
								aria-hidden
							/>
						)}
					</button>

					<div className="relative flex-1">
						<div
							ref={scrollContainerRef}
							className={[
								"relative w-full overflow-x-auto overflow-y-hidden rounded-lg bg-gray-12 ring-1 ring-gray-5",
								"[&::-webkit-scrollbar]:h-1 [&::-webkit-scrollbar-thumb]:rounded-full [&::-webkit-scrollbar-thumb]:bg-white/20 [&::-webkit-scrollbar-track]:bg-transparent",
								"overscroll-x-contain",
							].join(" ")}
							style={{
								scrollbarColor: "rgba(255,255,255,0.2) transparent",
								boxShadow: [
									"0 1px 2px rgba(15,23,42,0.05)",
									"0 4px 12px -2px rgba(15,23,42,0.08)",
									"0 16px 32px -12px rgba(15,23,42,0.10)",
								].join(", "),
							}}
						>
							<div
								ref={timelineRef}
								onPointerDown={handleTimelinePointerDown}
								className="group relative h-16 cursor-pointer select-none"
								style={{
									width: `${zoom * 100}%`,
									minWidth: "100%",
								}}
							>
								<div className="absolute inset-0 flex">
									{thumbnailSlots.map((slot) => (
										<div
											key={slot.key}
											className="relative min-w-0 flex-1 overflow-hidden border-r border-white/[0.04] bg-gray-12 last:border-r-0"
										>
											{slot.src ? (
												<div
													className="absolute inset-0 bg-cover bg-center opacity-95"
													style={{
														backgroundImage: `url(${JSON.stringify(slot.src)})`,
													}}
												/>
											) : (
												<div className="absolute inset-0 bg-gradient-to-br from-gray-11 to-gray-12" />
											)}
										</div>
									))}
								</div>

								<div
									className="pointer-events-none absolute inset-y-0 left-0 bg-black/70"
									style={{
										width: `${trimStartPct}%`,
									}}
								/>
								<div
									className="pointer-events-none absolute inset-y-0 right-0 bg-black/70"
									style={{
										width: `${100 - trimEndPct}%`,
									}}
								/>

								{timelineDisplaySegments.map((clip, index) => {
									const isFirst = index === 0;
									const isLast = index === timelineDisplaySegments.length - 1;
									const hasMultipleClips = timelineDisplaySegments.length > 1;
									const isActive = activeSegmentId === clip.id;
									const startPct = getTimePercent(
										clip.displayStart,
										timelineDisplayDuration,
									);
									const endPct = getTimePercent(
										clip.displayEnd,
										timelineDisplayDuration,
									);
									const widthPct = Math.max(0, endPct - startPct);
									return (
										<Fragment key={`clip-${clip.id}`}>
											<div
												className={[
													"pointer-events-none absolute inset-y-0 z-[5] overflow-hidden rounded-md transition-colors",
													!hasMultipleClips
														? ""
														: isActive
															? "bg-white/[0.10] ring-2 ring-inset ring-blue-400"
															: "bg-black/35 ring-1 ring-inset ring-white/15",
												].join(" ")}
												style={{
													left: `calc(${startPct}% + 1.5px)`,
													width: `calc(${widthPct}% - 3px)`,
												}}
											>
												<div className="absolute inset-x-0 top-0 h-1.5 bg-blue-500" />
												<div className="absolute inset-x-0 bottom-0 h-1.5 bg-blue-500" />
											</div>

											<button
												type="button"
												aria-label={isFirst ? "Trim start" : "Trim clip start"}
												data-trim-handle
												onPointerDown={(event) =>
													startClipEdgeDrag(clip.id, "start", isFirst, event)
												}
												className={[
													"absolute inset-y-0 z-20 flex cursor-ew-resize touch-none items-center justify-center bg-blue-500 text-white transition hover:bg-blue-400 active:bg-blue-600",
													isFirst
														? "w-6 rounded-l-lg shadow-[0_1px_2px_rgba(0,0,0,0.3),0_2px_8px_-1px_rgba(59,130,246,0.55)]"
														: "rounded-l-md shadow-[0_1px_2px_rgba(0,0,0,0.35)]",
													activeHandle === "start" && isFirst
														? "ring-2 ring-blue-300 ring-inset"
														: "",
												].join(" ")}
												style={
													isFirst
														? { left: `${startPct}%` }
														: {
																left: `${startPct}%`,
																width: `min(0.75rem, ${(widthPct / 3).toFixed(3)}%)`,
															}
												}
											>
												{isFirst ? (
													<ChevronLeft
														className="size-5"
														strokeWidth={3}
														aria-hidden
													/>
												) : (
													<span
														className="h-5 w-0.5 rounded-full bg-white/85"
														aria-hidden
													/>
												)}
											</button>

											<button
												type="button"
												aria-label={isLast ? "Trim end" : "Trim clip end"}
												data-trim-handle
												onPointerDown={(event) =>
													startClipEdgeDrag(clip.id, "end", isLast, event)
												}
												className={[
													"absolute inset-y-0 z-20 flex -translate-x-full cursor-ew-resize touch-none items-center justify-center bg-blue-500 text-white transition hover:bg-blue-400 active:bg-blue-600",
													isLast
														? "w-6 rounded-r-lg shadow-[0_1px_2px_rgba(0,0,0,0.3),0_2px_8px_-1px_rgba(59,130,246,0.55)]"
														: "rounded-r-md shadow-[0_1px_2px_rgba(0,0,0,0.35)]",
													activeHandle === "end" && isLast
														? "ring-2 ring-blue-300 ring-inset"
														: "",
												].join(" ")}
												style={
													isLast
														? { left: `${endPct}%` }
														: {
																left: `${endPct}%`,
																width: `min(0.75rem, ${(widthPct / 3).toFixed(3)}%)`,
															}
												}
											>
												{isLast ? (
													<ChevronRight
														className="size-5"
														strokeWidth={3}
														aria-hidden
													/>
												) : (
													<span
														className="h-5 w-0.5 rounded-full bg-white/85"
														aria-hidden
													/>
												)}
											</button>
										</Fragment>
									);
								})}

								{timelineDisplaySplitPoints.map((splitPoint, index) => {
									const positionPercent = getTimePercent(
										splitPoint.time,
										timelineDisplayDuration,
									);
									return (
										<button
											key={`merge-${splitPoint.id}`}
											type="button"
											aria-label="Remove cut"
											title="Remove cut"
											data-trim-handle
											onPointerDown={(event) => event.stopPropagation()}
											onClick={(event) => {
												event.stopPropagation();
												removeSplitAtIndex(index);
											}}
											className="absolute -top-9 left-0 z-[50] flex size-4 -translate-x-1/2 items-center justify-center rounded-full bg-gray-12 text-white opacity-0 shadow-[0_2px_6px_rgba(0,0,0,0.45)] ring-1 ring-black/30 transition-all hover:scale-110 hover:!opacity-100 focus-visible:opacity-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-400 group-hover:opacity-80 [@media(hover:none)]:opacity-70"
											style={{ left: `${positionPercent}%` }}
										>
											<X className="size-2.5" strokeWidth={3} aria-hidden />
										</button>
									);
								})}
							</div>
						</div>

						<div className="pointer-events-none absolute bottom-0 left-0 right-0 z-40 h-[92px] overflow-hidden">
							<div
								ref={playheadOverlayRef}
								className="absolute bottom-0 left-0 h-[92px] will-change-transform"
								style={{
									transform: "translate3d(-9999px, 0, 0) translateX(-50%)",
								}}
							>
								<div className="absolute left-1/2 top-0 -translate-x-1/2 whitespace-nowrap rounded-md bg-white px-1.5 py-0.5 font-mono text-[10px] font-semibold tabular-nums text-black shadow-[0_2px_8px_rgba(0,0,0,0.45)]">
									<PlayheadClock
										clock={playheadClock}
										format={formatClockWithHundredths}
									/>
								</div>

								<div className="absolute left-1/2 top-6 size-2.5 -translate-x-1/2 rounded-full bg-white shadow-[0_0_0_1.5px_rgba(0,0,0,0.55),0_2px_4px_rgba(0,0,0,0.45)]" />
								<div className="absolute bottom-0 left-1/2 top-[34px] w-[2.5px] -translate-x-1/2 bg-white shadow-[0_0_0_1px_rgba(0,0,0,0.55),0_0_4px_rgba(0,0,0,0.3)]" />
							</div>
						</div>
					</div>
				</div>

				<div className="mt-4 flex items-center justify-between gap-3 px-1 sm:mt-5">
					<button
						type="button"
						title="Split at the playhead (S)"
						onClick={handleSplit}
						className="inline-flex h-9 select-none items-center gap-1.5 rounded-full px-3.5 text-[13px] font-medium text-gray-12 transition hover:bg-gray-3 active:bg-gray-4"
					>
						<Scissors className="size-3.5" aria-hidden />
						<span>Split</span>
					</button>

					<div className="flex items-center gap-3">
						<div className="inline-flex items-baseline gap-1.5 font-mono text-[12px] tabular-nums">
							<span className="font-semibold text-gray-12">
								<PlayheadClock clock={playheadClock} format={formatClock} />
							</span>
							<span className="text-gray-9">/</span>
							<span
								className={
									outputDuration < video.duration - 0.05
										? "font-semibold text-blue-600"
										: "text-gray-10"
								}
							>
								{formatClock(outputDuration)}
							</span>
						</div>

						<div className="hidden sm:block h-5 w-px bg-gray-5" />

						<div className="hidden sm:flex items-center gap-1.5">
							<button
								type="button"
								aria-label="Zoom out"
								title="Zoom out (−)"
								onClick={() => updateZoomAround(zoom / 1.25)}
								disabled={zoom <= MIN_ZOOM + 0.01}
								className="inline-flex size-7 items-center justify-center rounded-full text-gray-12 transition hover:bg-gray-3 active:bg-gray-4 disabled:pointer-events-none disabled:opacity-30"
							>
								<Minus className="size-3.5" />
							</button>
							<input
								type="range"
								aria-label="Zoom level"
								min={MIN_ZOOM}
								max={MAX_ZOOM}
								step={0.25}
								value={zoom}
								onChange={(event) =>
									updateZoomAround(Number.parseFloat(event.target.value))
								}
								className="h-1 w-28 cursor-pointer appearance-none rounded-full bg-gray-5 accent-gray-12 [&::-webkit-slider-thumb]:size-3 [&::-webkit-slider-thumb]:appearance-none [&::-webkit-slider-thumb]:rounded-full [&::-webkit-slider-thumb]:bg-gray-12 [&::-webkit-slider-thumb]:shadow [&::-moz-range-thumb]:size-3 [&::-moz-range-thumb]:rounded-full [&::-moz-range-thumb]:border-0 [&::-moz-range-thumb]:bg-gray-12"
							/>
							<button
								type="button"
								aria-label="Zoom in"
								title="Zoom in (+)"
								onClick={() => updateZoomAround(zoom * 1.25)}
								disabled={zoom >= MAX_ZOOM - 0.01}
								className="inline-flex size-7 items-center justify-center rounded-full text-gray-12 transition hover:bg-gray-3 active:bg-gray-4 disabled:pointer-events-none disabled:opacity-30"
							>
								<Plus className="size-3.5" />
							</button>
						</div>
					</div>

					<ToolButton
						tone="danger"
						disabled={!canDeleteSegment}
						onClick={handleDelete}
						icon={<Trash2 className="size-3.5" aria-hidden />}
						label="Delete"
					/>
				</div>
			</main>

			{video.transcriptionStatus === "COMPLETE" && (
				<MemoTranscriptSidebar
					videoId={video.id}
					videoRef={videoRef}
					keepRanges={keepRanges}
					onDeleteRanges={handleTranscriptDelete}
				/>
			)}

			<Dialog
				open={showRestoreConfirm}
				onOpenChange={(open) => {
					if (isRestoring) return;
					setShowRestoreConfirm(open);
				}}
			>
				<DialogContent className="max-w-sm p-0">
					<DialogHeader icon={<RotateCcw className="size-5" />}>
						<DialogTitle>Restore original video?</DialogTitle>
					</DialogHeader>
					<DialogDescription>
						This discards your edits and brings back the video as it was before
						them. This can't be undone.
					</DialogDescription>
					<DialogFooter>
						<Button
							variant="gray"
							size="sm"
							disabled={isRestoring}
							onClick={() => setShowRestoreConfirm(false)}
						>
							Cancel
						</Button>
						<Button
							variant="destructive"
							size="sm"
							spinner={isRestoring}
							disabled={isRestoring}
							onClick={handleRestore}
						>
							{isRestoring ? "Restoring" : "Restore original"}
						</Button>
					</DialogFooter>
				</DialogContent>
			</Dialog>
		</div>
	);
}
