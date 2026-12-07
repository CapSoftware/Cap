"use client";

import {
	Button,
	DropdownMenu,
	DropdownMenuContent,
	DropdownMenuItem,
	DropdownMenuLabel,
	DropdownMenuSub,
	DropdownMenuSubContent,
	DropdownMenuSubTrigger,
	DropdownMenuTrigger,
	LogoSpinner,
} from "@cap/ui";
import * as SliderPrimitive from "@radix-ui/react-slider";
import { Slot } from "@radix-ui/react-slot";
import {
	AlertTriangleIcon,
	AudioLinesIcon,
	CaptionsOffIcon,
	CheckIcon,
	DownloadIcon,
	FastForwardIcon,
	GaugeIcon,
	GlobeIcon,
	Loader2Icon,
	Maximize2Icon,
	Minimize2Icon,
	PauseIcon,
	PictureInPicture2Icon,
	PictureInPictureIcon,
	PlayIcon,
	RefreshCcwIcon,
	RepeatIcon,
	RewindIcon,
	RotateCcwIcon,
	SettingsIcon,
	SubtitlesIcon,
	Volume1Icon,
	Volume2Icon,
	VolumeXIcon,
	ZapIcon,
} from "lucide-react";
import { createMediaStore } from "media-chrome/media-store/media-store";
import { stateMediator } from "media-chrome/media-store/state-mediator";
import {
	MediaActionTypes,
	MediaContext,
	MediaProvider,
	type MediaState,
	timeUtils,
	useMediaDispatch,
} from "media-chrome/react/media-store";
import { AnimatePresence, MotionConfig, motion } from "motion/react";
import * as React from "react";
import { forwardRef, useEffect } from "react";
import * as ReactDOM from "react-dom";
import { useComposedRefs } from "@/app/lib/compose-refs";
import { cn } from "@/app/lib/utils";
import {
	formatPlaybackDuration,
	normalizePlaybackSpeed,
	PLAYBACK_SPEEDS,
} from "@/lib/playback-speed";
import { seekLength } from "../early-length";
import { displayedMediaTime } from "../media-source-refresh";
import { Button as PlayerButton } from "./button";
import {
	createHandledKeyTracker,
	hasBrowserShortcutModifier,
} from "./shortcut-modifiers";
import {
	Tooltip,
	TooltipContent,
	TooltipProvider,
	TooltipTrigger,
} from "./tooltip";

const ROOT_NAME = "MediaPlayer";
const SEEK_NAME = "MediaPlayerSeek";
const SETTINGS_NAME = "MediaPlayerSettings";
const VOLUME_NAME = "MediaPlayerVolume";
const PLAYBACK_SPEED_NAME = "MediaPlayerPlaybackSpeed";

const FLOATING_MENU_SIDE_OFFSET = 10;
const CONTROL_TOOLTIP_SIDE_OFFSET = 6;
const SPEEDS: number[] = [...PLAYBACK_SPEEDS];
const VOLUME_INDICATOR_BARS = Array.from({ length: 10 }, (_, index) => ({
	id: `volume-bar-${index}`,
	position: index,
	height: 12 + index * 2,
	animationDelay: `${index * 50}ms`,
}));

const SEEK_STEP_SHORT = 5;
const SEEK_STEP_LONG = 10;
// Sliders are left out on purpose: they have no Space action of their own, so
// Space on a focused seek bar still plays and pauses.
const PLAYER_CONTROL_SELECTOR =
	'button,a[href],input,select,textarea,summary,[role="button"],[role="switch"],[role="menuitem"],[role="menuitemradio"],[role="menuitemcheckbox"]';
const SEEK_COLLISION_PADDING = 10;
const SEEK_TOOLTIP_WIDTH_FALLBACK = 240;

const SEEK_HOVER_PERCENT = "--seek-hover-percent";
const SEEK_TOOLTIP_X = "--seek-tooltip-x";
const SEEK_TOOLTIP_Y = "--seek-tooltip-y";

const SPRITE_CONTAINER_WIDTH = 224;
const SPRITE_CONTAINER_HEIGHT = 128;

const DEFAULT_SEEKABLE: [number, number] = [0, 0];
const DEFAULT_BUFFERED: (readonly [number, number])[] = [];
type ChapterCue = Pick<VTTCue, "text" | "startTime" | "endTime">;
type SubtitleTrack = Pick<TextTrack, "kind" | "label" | "language">;
type RenditionInfo = {
	src?: string;
	id?: string;
	width?: number;
	height?: number;
	bitrate?: number;
	frameRate?: number;
	codec?: string;
	readonly selected?: boolean;
};

const DEFAULT_CUES: readonly ChapterCue[] = [];
const DEFAULT_SUBTITLES_LIST: readonly SubtitleTrack[] = [];
const DEFAULT_SUBTITLES_SHOWING: readonly SubtitleTrack[] = [];
const DEFAULT_RENDITION_LIST: readonly RenditionInfo[] = [];

type S = Partial<MediaState>;
const selectPaused = (s: S) => s.mediaPaused ?? true;
const selectFullscreen = (s: S) => s.mediaIsFullscreen ?? false;
const selectLoading = (s: S) => s.mediaLoading ?? false;
const selectHasPlayed = (s: S) => s.mediaHasPlayed ?? false;
const selectError = (s: S) => s.mediaError;
const selectVolume = (s: S) => s.mediaVolume ?? 1;
const selectMuted = (s: S) => s.mediaMuted ?? false;
const selectVolumeLevel = (s: S) => s.mediaVolumeLevel ?? "high";
const selectCurrentTime = (s: S) => s.mediaCurrentTime ?? 0;
const selectDuration = (s: S) => s.mediaDuration ?? 0;
const selectSeekable = (s: S) => s.mediaSeekable ?? DEFAULT_SEEKABLE;
const selectBuffered = (s: S) => s.mediaBuffered ?? DEFAULT_BUFFERED;
const selectEnded = (s: S) => s.mediaEnded ?? false;
const selectChaptersCues = (s: S) => s.mediaChaptersCues ?? DEFAULT_CUES;
const selectPreviewTime = (s: S) => s.mediaPreviewTime;
const selectPreviewImage = (s: S) => s.mediaPreviewImage;
const selectPreviewCoords = (s: S) => s.mediaPreviewCoords;
const selectPlaybackRate = (s: S) => s.mediaPlaybackRate ?? 1;
const selectPip = (s: S) => s.mediaIsPip ?? false;
const selectSubtitlesList = (s: S) =>
	s.mediaSubtitlesList ?? DEFAULT_SUBTITLES_LIST;
const selectSubtitlesShowing = (s: S) =>
	s.mediaSubtitlesShowing ?? DEFAULT_SUBTITLES_SHOWING;
const selectRenditionList = (s: S) =>
	s.mediaRenditionList ?? DEFAULT_RENDITION_LIST;
const selectRenditionSelected = (s: S) => s.mediaRenditionSelected;

const EMPTY_MEDIA_STATE = Object.freeze({}) as Partial<MediaState>;

const playerStateMediator: typeof stateMediator = {
	...stateMediator,
	mediaCurrentTime: {
		...stateMediator.mediaCurrentTime,
		get: ({ media }) => (media ? displayedMediaTime(media) : 0),
	},
};

function useMediaOwnerRef<T extends HTMLElement>(type: string) {
	const store = React.useContext(MediaContext);
	// Media Chrome recreates its ref callbacks on every render. Reattaching
	// the same element refreshes snapshots and can loop subscribed controls.
	return React.useCallback(
		(element: T | null) => {
			store?.dispatch({ type, detail: element });
		},
		[store, type],
	);
}

const serverSnapshotCache = new Map<
	(state: Partial<MediaState>) => unknown,
	unknown
>();

function useMediaSelector<T>(selector: (state: Partial<MediaState>) => T): T {
	const store = React.useContext(MediaContext);

	const subscribe = React.useCallback(
		(cb: () => void) => {
			if (!store?.subscribe) return () => {};
			return store.subscribe(cb);
		},
		[store],
	);

	const getSnapshot = React.useCallback(
		() => selector(store?.getState?.() ?? EMPTY_MEDIA_STATE),
		[store, selector],
	);

	if (!serverSnapshotCache.has(selector)) {
		serverSnapshotCache.set(selector, selector(EMPTY_MEDIA_STATE));
	}
	const cached = serverSnapshotCache.get(selector) as T;
	const getServerSnapshot = React.useCallback(() => cached, [cached]);

	return React.useSyncExternalStore(subscribe, getSnapshot, getServerSnapshot);
}

type Direction = "ltr" | "rtl";

const DirectionContext = React.createContext<Direction | undefined>(undefined);

function useDirection(dirProp?: Direction): Direction {
	const contextDir = React.useContext(DirectionContext);
	return dirProp ?? contextDir ?? "ltr";
}

function useLazyRef<T>(fn: () => T) {
	const ref = React.useRef<T | null>(null);

	if (ref.current === null) {
		ref.current = fn();
	}

	return ref as React.RefObject<T>;
}

interface StoreState {
	controlsVisible: boolean;
	dragging: boolean;
	menuOpen: boolean;
	volumeIndicatorVisible: boolean;
}

interface Store {
	subscribe: (cb: () => void) => () => void;
	getState: () => StoreState;
	setState: (
		key: keyof StoreState,
		value: StoreState[keyof StoreState],
	) => void;
	notify: () => void;
}

function createStore(
	listenersRef: React.RefObject<Set<() => void>>,
	stateRef: React.RefObject<StoreState>,
	onValueChange?: Partial<{
		[K in keyof StoreState]: (value: StoreState[K], store: Store) => void;
	}>,
): Store {
	const store: Store = {
		subscribe: (cb) => {
			listenersRef.current?.add(cb);
			return () => listenersRef.current?.delete(cb);
		},
		getState: () => stateRef.current!,
		setState: (key, value) => {
			if (Object.is(stateRef.current?.[key], value)) return;
			stateRef.current![key] = value;
			onValueChange?.[key]?.(value, store);
			store.notify();
		},
		notify: () => {
			for (const cb of listenersRef.current ?? []) {
				cb();
			}
		},
	};

	return store;
}

const StoreContext = React.createContext<Store | null>(null);

function useStoreContext(consumerName: string) {
	const context = React.useContext(StoreContext);
	if (!context) {
		throw new Error(`\`${consumerName}\` must be used within \`${ROOT_NAME}\``);
	}
	return context;
}

function useStoreSelector<U>(selector: (state: StoreState) => U): U {
	const storeContext = useStoreContext("useStoreSelector");

	const getSnapshot = React.useCallback(
		() => selector(storeContext.getState()),
		[storeContext, selector],
	);

	return React.useSyncExternalStore(
		storeContext.subscribe,
		getSnapshot,
		getSnapshot,
	);
}

interface MediaPlayerContextValue {
	mediaId: string;
	labelId: string;
	descriptionId: string;
	dir: Direction;
	rootRef: React.RefObject<HTMLDivElement | null>;
	mediaRef: React.RefObject<HTMLVideoElement | HTMLAudioElement | null>;
	portalContainer: Element | DocumentFragment | null;
	tooltipDelayDuration: number;
	tooltipSideOffset: number;
	disabled: boolean;
	isVideo: boolean;
	withoutTooltip: boolean;
}

const MediaPlayerContext = React.createContext<MediaPlayerContextValue | null>(
	null,
);

function useMediaPlayerContext(consumerName: string) {
	const context = React.useContext(MediaPlayerContext);
	if (!context) {
		throw new Error(`\`${consumerName}\` must be used within \`${ROOT_NAME}\``);
	}
	return context;
}

interface MediaPlayerRootProps
	extends Omit<React.ComponentProps<"div">, "onTimeUpdate" | "onVolumeChange"> {
	onPlay?: () => void;
	onPause?: () => void;
	onEnded?: () => void;
	onTimeUpdate?: (time: number) => void;
	onVolumeChange?: (volume: number) => void;
	onMuted?: (muted: boolean) => void;
	onMediaError?: (error: MediaError | null) => void;
	onPipError?: (error: unknown, state: "enter" | "exit") => void;
	onFullscreenChange?: (fullscreen: boolean) => void;
	dir?: Direction;
	label?: string;
	tooltipDelayDuration?: number;
	tooltipSideOffset?: number;
	asChild?: boolean;
	autoHide?: boolean;
	disabled?: boolean;
	withoutTooltip?: boolean;
}

function MediaPlayerRoot(props: MediaPlayerRootProps) {
	const listenersRef = useLazyRef(() => new Set<() => void>());
	const stateRef = useLazyRef<StoreState>(() => ({
		controlsVisible: true,
		dragging: false,
		menuOpen: false,
		volumeIndicatorVisible: false,
	}));

	const store = React.useMemo(
		() => createStore(listenersRef, stateRef),
		[listenersRef, stateRef],
	);
	const mediaStore = React.useMemo(
		() =>
			createMediaStore({
				documentElement: globalThis.document,
				stateMediator: playerStateMediator,
			}),
		[],
	);

	return (
		<MediaProvider mediaStore={mediaStore}>
			<StoreContext.Provider value={store}>
				<MediaPlayerRootImpl {...props} />
			</StoreContext.Provider>
		</MediaProvider>
	);
}

function MediaPlayerRootImpl(props: MediaPlayerRootProps) {
	const {
		onPlay,
		onPause,
		onEnded,
		onTimeUpdate,
		onFullscreenChange,
		onVolumeChange,
		onMuted,
		onMediaError,
		onPipError,
		dir: dirProp,
		label,
		tooltipDelayDuration = 600,
		tooltipSideOffset = FLOATING_MENU_SIDE_OFFSET,
		asChild,
		autoHide = false,
		disabled = false,
		withoutTooltip = false,
		children,
		className,
		ref,
		...rootImplProps
	} = props;

	const mediaId = React.useId();
	const labelId = React.useId();
	const descriptionId = React.useId();

	const rootRef = React.useRef<HTMLDivElement | null>(null);
	const fullscreenRef = useMediaOwnerRef<HTMLDivElement>(
		MediaActionTypes.FULLSCREEN_ELEMENT_CHANGE_REQUEST,
	);
	const composedRef = useComposedRefs(ref, rootRef, fullscreenRef);

	const dir = useDirection(dirProp);
	const dispatch = useMediaDispatch();
	const mediaRef = React.useRef<HTMLVideoElement | HTMLAudioElement | null>(
		null,
	);

	const store = useStoreContext(ROOT_NAME);

	const controlsVisible = useStoreSelector((state) => state.controlsVisible);
	const dragging = useStoreSelector((state) => state.dragging);
	const menuOpen = useStoreSelector((state) => state.menuOpen);

	const hideControlsTimeoutRef = React.useRef<NodeJS.Timeout | null>(null);
	const volumeIndicatorTimeoutRef = React.useRef<NodeJS.Timeout | null>(null);
	const [handledKeys] = React.useState(createHandledKeyTracker);

	const mediaPaused = useMediaSelector(selectPaused);
	const isFullscreen = useMediaSelector(selectFullscreen);

	const [mounted, setMounted] = React.useState(false);
	React.useLayoutEffect(() => setMounted(true), []);

	const portalContainer = mounted
		? isFullscreen
			? rootRef.current
			: globalThis.document.body
		: null;

	const isVideo =
		(typeof HTMLVideoElement !== "undefined" &&
			mediaRef.current instanceof HTMLVideoElement) ||
		mediaRef.current?.tagName?.toLowerCase() === "mux-player";

	const onControlsShow = React.useCallback(() => {
		store.setState("controlsVisible", true);

		if (hideControlsTimeoutRef.current) {
			clearTimeout(hideControlsTimeoutRef.current);
		}

		if (autoHide && !mediaPaused && !menuOpen && !dragging) {
			hideControlsTimeoutRef.current = setTimeout(() => {
				store.setState("controlsVisible", false);
			}, 3000);
		}
	}, [store.setState, autoHide, mediaPaused, menuOpen, dragging]);

	const onVolumeIndicatorTrigger = React.useCallback(() => {
		if (menuOpen) return;

		store.setState("volumeIndicatorVisible", true);

		if (volumeIndicatorTimeoutRef.current) {
			clearTimeout(volumeIndicatorTimeoutRef.current);
		}

		volumeIndicatorTimeoutRef.current = setTimeout(() => {
			store.setState("volumeIndicatorVisible", false);
		}, 2000);

		if (autoHide) {
			onControlsShow();
		}
	}, [store.setState, menuOpen, autoHide, onControlsShow]);

	const onMouseLeave = React.useCallback(
		(event: React.MouseEvent<HTMLDivElement>) => {
			rootImplProps.onMouseLeave?.(event);

			if (event.defaultPrevented) return;

			if (autoHide && !mediaPaused && !menuOpen && !dragging) {
				store.setState("controlsVisible", false);
			}
		},
		[
			store.setState,
			rootImplProps.onMouseLeave,
			autoHide,
			mediaPaused,
			menuOpen,
			dragging,
		],
	);

	const onMouseMove = React.useCallback(
		(event: React.MouseEvent<HTMLDivElement>) => {
			rootImplProps.onMouseMove?.(event);

			if (event.defaultPrevented) return;

			if (autoHide) {
				onControlsShow();
			}
		},
		[autoHide, rootImplProps.onMouseMove, onControlsShow],
	);

	React.useEffect(() => {
		if (mediaPaused || menuOpen || dragging) {
			store.setState("controlsVisible", true);
			if (hideControlsTimeoutRef.current) {
				clearTimeout(hideControlsTimeoutRef.current);
			}
			return;
		}

		if (autoHide) {
			onControlsShow();
		}
	}, [
		store.setState,
		onControlsShow,
		autoHide,
		menuOpen,
		mediaPaused,
		dragging,
	]);

	const onKeyDown = React.useCallback(
		(event: React.KeyboardEvent<HTMLDivElement>) => {
			if (disabled) return;

			rootImplProps.onKeyDown?.(event);

			if (event.defaultPrevented) return;

			const mediaElement = mediaRef.current;
			if (!mediaElement) return;

			const isMediaFocused = document.activeElement === mediaElement;
			const isPlayerFocused =
				document.activeElement?.closest('[data-slot="media-player"]') !== null;

			if (!isMediaFocused && !isPlayerFocused) return;
			if (hasBrowserShortcutModifier(event)) return;

			const key = event.key.toLowerCase();

			// Space and Enter belong to the focused control, so they press it
			// instead of toggling playback.
			const target = event.target as HTMLElement;
			if (
				(key === " " || key === "enter") &&
				target !== event.currentTarget &&
				target !== mediaElement &&
				target.closest(PLAYER_CONTROL_SELECTOR)
			) {
				return;
			}

			if (autoHide) onControlsShow();

			handledKeys.down(key);

			switch (key) {
				case " ":
				case "k":
					event.preventDefault();
					dispatch({
						type: mediaElement.paused
							? MediaActionTypes.MEDIA_PLAY_REQUEST
							: MediaActionTypes.MEDIA_PAUSE_REQUEST,
					});
					break;

				case "f":
					event.preventDefault();
					dispatch({
						type: document.fullscreenElement
							? MediaActionTypes.MEDIA_EXIT_FULLSCREEN_REQUEST
							: MediaActionTypes.MEDIA_ENTER_FULLSCREEN_REQUEST,
					});
					break;

				case "m": {
					event.preventDefault();
					if (isVideo) {
						onVolumeIndicatorTrigger();
					}
					dispatch({
						type: mediaElement.muted
							? MediaActionTypes.MEDIA_UNMUTE_REQUEST
							: MediaActionTypes.MEDIA_MUTE_REQUEST,
					});
					break;
				}

				case "arrowright":
					event.preventDefault();
					if (
						isVideo ||
						(mediaElement instanceof HTMLAudioElement && event.shiftKey)
					) {
						dispatch({
							type: MediaActionTypes.MEDIA_SEEK_REQUEST,
							detail: Math.min(
								seekLength(mediaElement, mediaElement.duration),
								mediaElement.currentTime + SEEK_STEP_SHORT,
							),
						});
					}
					break;

				case "arrowleft":
					event.preventDefault();
					if (
						isVideo ||
						(mediaElement instanceof HTMLAudioElement && event.shiftKey)
					) {
						dispatch({
							type: MediaActionTypes.MEDIA_SEEK_REQUEST,
							detail: Math.max(0, mediaElement.currentTime - SEEK_STEP_SHORT),
						});
					}
					break;

				case "arrowup":
					event.preventDefault();
					if (isVideo) {
						onVolumeIndicatorTrigger();
						dispatch({
							type: MediaActionTypes.MEDIA_VOLUME_REQUEST,
							detail: Math.min(1, mediaElement.volume + 0.1),
						});
					}
					break;

				case "arrowdown":
					event.preventDefault();
					if (isVideo) {
						onVolumeIndicatorTrigger();
						dispatch({
							type: MediaActionTypes.MEDIA_VOLUME_REQUEST,
							detail: Math.max(0, mediaElement.volume - 0.1),
						});
					}
					break;

				case "<": {
					event.preventDefault();
					const currentRate = mediaElement.playbackRate;
					const currentIndex = SPEEDS.indexOf(currentRate);
					const newIndex = Math.max(0, currentIndex - 1);
					const newRate = SPEEDS[newIndex] ?? 1;
					dispatch({
						type: MediaActionTypes.MEDIA_PLAYBACK_RATE_REQUEST,
						detail: newRate,
					});
					break;
				}

				case ">": {
					event.preventDefault();
					const currentRate = mediaElement.playbackRate;
					const currentIndex = SPEEDS.indexOf(currentRate);
					const newIndex = Math.min(SPEEDS.length - 1, currentIndex + 1);
					const newRate = SPEEDS[newIndex] ?? 1;
					dispatch({
						type: MediaActionTypes.MEDIA_PLAYBACK_RATE_REQUEST,
						detail: newRate,
					});
					break;
				}

				// case "c":
				//   event.preventDefault();
				//   if (isVideo && mediaElement.textTracks.length > 0) {
				//     dispatch({
				//       type: MediaActionTypes.MEDIA_TOGGLE_SUBTITLES_REQUEST,
				//     });
				//   }
				//   break;

				case "d": {
					const hasDownload = mediaElement.querySelector(
						'[data-slot="media-player-download"]',
					);

					if (!hasDownload) break;

					event.preventDefault();
					if (mediaElement.currentSrc) {
						const link = document.createElement("a");
						link.href = mediaElement.currentSrc;
						link.download = "";
						document.body.appendChild(link);
						link.click();
						document.body.removeChild(link);
					}
					break;
				}

				case "p": {
					event.preventDefault();
					if (isVideo && "requestPictureInPicture" in mediaElement) {
						const isPip = document.pictureInPictureElement === mediaElement;
						dispatch({
							type: isPip
								? MediaActionTypes.MEDIA_EXIT_PIP_REQUEST
								: MediaActionTypes.MEDIA_ENTER_PIP_REQUEST,
						});
						if (isPip) {
							document.exitPictureInPicture().catch((error) => {
								onPipError?.(error, "exit");
							});
						} else {
							mediaElement.requestPictureInPicture().catch((error) => {
								onPipError?.(error, "enter");
							});
						}
					}
					break;
				}

				case "r": {
					event.preventDefault();
					mediaElement.loop = !mediaElement.loop;
					break;
				}

				case "j": {
					event.preventDefault();
					dispatch({
						type: MediaActionTypes.MEDIA_SEEK_REQUEST,
						detail: Math.max(0, mediaElement.currentTime - SEEK_STEP_LONG),
					});
					break;
				}

				case "l": {
					event.preventDefault();
					dispatch({
						type: MediaActionTypes.MEDIA_SEEK_REQUEST,
						detail: Math.min(
							seekLength(mediaElement, mediaElement.duration),
							mediaElement.currentTime + SEEK_STEP_LONG,
						),
					});
					break;
				}

				case "0":
				case "1":
				case "2":
				case "3":
				case "4":
				case "5":
				case "6":
				case "7":
				case "8":
				case "9": {
					event.preventDefault();
					const percent = Number.parseInt(event.key, 10) / 10;
					const seekTime =
						seekLength(mediaElement, mediaElement.duration) * percent;
					dispatch({
						type: MediaActionTypes.MEDIA_SEEK_REQUEST,
						detail: seekTime,
					});
					break;
				}

				case "home": {
					event.preventDefault();
					dispatch({
						type: MediaActionTypes.MEDIA_SEEK_REQUEST,
						detail: 0,
					});
					break;
				}

				case "end": {
					event.preventDefault();
					dispatch({
						type: MediaActionTypes.MEDIA_SEEK_REQUEST,
						detail: seekLength(mediaElement, mediaElement.duration),
					});
					break;
				}
			}
		},
		[
			dispatch,
			rootImplProps.onKeyDown,
			onVolumeIndicatorTrigger,
			onPipError,
			disabled,
			isVideo,
			onControlsShow,
			autoHide,
			handledKeys,
		],
	);

	const onKeyUp = React.useCallback(
		(event: React.KeyboardEvent<HTMLDivElement>) => {
			rootImplProps.onKeyUp?.(event);

			const key = event.key.toLowerCase();
			if (!handledKeys.up(key)) return;
			if (key === "arrowup" || key === "arrowdown" || key === "m") {
				onVolumeIndicatorTrigger();
			}
		},
		[rootImplProps.onKeyUp, onVolumeIndicatorTrigger, handledKeys],
	);

	React.useEffect(() => {
		const mediaElement = mediaRef.current;
		if (!mediaElement) return;

		const handleTimeUpdate = () => onTimeUpdate?.(mediaElement.currentTime);
		const handleVolumeChange = () => {
			onVolumeChange?.(mediaElement.volume);
			onMuted?.(mediaElement.muted);
		};
		const handleError = () => onMediaError?.(mediaElement.error);
		const handleFullscreenChange = () =>
			onFullscreenChange?.(!!document.fullscreenElement);

		if (onPlay) mediaElement.addEventListener("play", onPlay);
		if (onPause) mediaElement.addEventListener("pause", onPause);
		if (onEnded) mediaElement.addEventListener("ended", onEnded);
		if (onTimeUpdate)
			mediaElement.addEventListener("timeupdate", handleTimeUpdate);
		if (onVolumeChange)
			mediaElement.addEventListener("volumechange", handleVolumeChange);
		if (onMediaError) mediaElement.addEventListener("error", handleError);
		if (onFullscreenChange) {
			document.addEventListener("fullscreenchange", handleFullscreenChange);
		}

		return () => {
			if (onPlay) mediaElement.removeEventListener("play", onPlay);
			if (onPause) mediaElement.removeEventListener("pause", onPause);
			if (onEnded) mediaElement.removeEventListener("ended", onEnded);
			if (onTimeUpdate)
				mediaElement.removeEventListener("timeupdate", handleTimeUpdate);
			if (onVolumeChange)
				mediaElement.removeEventListener("volumechange", handleVolumeChange);
			if (onMediaError) mediaElement.removeEventListener("error", handleError);
			if (onFullscreenChange) {
				document.removeEventListener(
					"fullscreenchange",
					handleFullscreenChange,
				);
			}
			if (volumeIndicatorTimeoutRef.current) {
				clearTimeout(volumeIndicatorTimeoutRef.current);
			}
			if (hideControlsTimeoutRef.current) {
				clearTimeout(hideControlsTimeoutRef.current);
			}
		};
	}, [
		onPlay,
		onPause,
		onEnded,
		onTimeUpdate,
		onVolumeChange,
		onMuted,
		onMediaError,
		onFullscreenChange,
	]);

	const contextValue = React.useMemo<MediaPlayerContextValue>(
		() => ({
			mediaId,
			labelId,
			descriptionId,
			dir,
			rootRef,
			mediaRef,
			portalContainer,
			tooltipDelayDuration,
			tooltipSideOffset,
			disabled,
			isVideo,
			withoutTooltip,
		}),
		[
			mediaId,
			labelId,
			descriptionId,
			dir,
			portalContainer,
			tooltipDelayDuration,
			tooltipSideOffset,
			disabled,
			isVideo,
			withoutTooltip,
		],
	);

	const RootPrimitive = asChild ? Slot : "div";

	return (
		<MotionConfig reducedMotion="user">
			<TooltipProvider>
				<MediaPlayerContext.Provider value={contextValue}>
					<RootPrimitive
						aria-labelledby={labelId}
						aria-describedby={descriptionId}
						aria-disabled={disabled}
						data-disabled={disabled ? "" : undefined}
						data-controls-visible={controlsVisible ? "" : undefined}
						data-slot="media-player"
						data-state={isFullscreen ? "fullscreen" : "windowed"}
						dir={dir}
						tabIndex={disabled ? undefined : 0}
						{...rootImplProps}
						ref={composedRef}
						onMouseLeave={onMouseLeave}
						onMouseMove={onMouseMove}
						onKeyDown={onKeyDown}
						onKeyUp={onKeyUp}
						className={cn(
							"dark relative isolate flex flex-col overflow-visible bg-background outline-none focus-visible:shadow-app-ring data-[disabled]:pointer-events-none data-[disabled]:opacity-50 [&_video]:relative [&_video]:object-contain",
							// The root never clips (overlays must escape), so a video whose
							// aspect exactly fills the box would paint square corners over
							// the root's radius. Inheriting keeps the video's corners in
							// lockstep with whatever radius the instance sets, including
							// rounded-none in the timeline's theater strip.
							"[&_video]:rounded-[inherit]",
							"data-[state=fullscreen]:[&_video]:size-full data-[state=fullscreen]:[&_video]:rounded-none [:fullscreen_&]:flex [:fullscreen_&]:h-full [:fullscreen_&]:max-h-screen [:fullscreen_&]:flex-col [:fullscreen_&]:justify-between",
							"[&_[data-slider]::before]:-top-4 [&_[data-slider]::before]:-bottom-2 [&_[data-slider]::before]:absolute [&_[data-slider]::before]:inset-x-0 [&_[data-slider]::before]:z-10 [&_[data-slider]::before]:h-8 [&_[data-slider]::before]:cursor-pointer [&_[data-slider]::before]:content-[''] [&_[data-slider]]:relative [&_[data-slot='media-player-seek']:not([data-hovering])::before]:cursor-default",
							"[&_video::-webkit-media-text-track-display]:top-auto! [&_video::-webkit-media-text-track-display]:bottom-[4%]! [&_video::-webkit-media-text-track-display]:mb-0! data-[state=fullscreen]:data-[controls-visible]:[&_video::-webkit-media-text-track-display]:bottom-[9%]! data-[controls-visible]:[&_video::-webkit-media-text-track-display]:bottom-[13%]! data-[state=fullscreen]:[&_video::-webkit-media-text-track-display]:bottom-[7%]!",
							className,
						)}
					>
						<span id={labelId} className="sr-only">
							{label ?? "Media player"}
						</span>
						<span id={descriptionId} className="sr-only">
							{isVideo
								? "Video player with custom controls for playback, volume, seeking, and more. Use space bar to play/pause, arrow keys (←/→) to seek, and arrow keys (↑/↓) to adjust volume."
								: "Audio player with custom controls for playback, volume, seeking, and more. Use space bar to play/pause, Shift + arrow keys (←/→) to seek, and arrow keys (↑/↓) to adjust volume."}
						</span>
						{children}
						<MediaPlayerVolumeIndicator />
					</RootPrimitive>
				</MediaPlayerContext.Provider>
			</TooltipProvider>
		</MotionConfig>
	);
}

interface MediaPlayerVideoProps extends React.ComponentProps<"video"> {
	asChild?: boolean;
}

const MediaPlayerVideo = forwardRef<HTMLVideoElement, MediaPlayerVideoProps>(
	(props: MediaPlayerVideoProps, ref) => {
		const { asChild, ...videoProps } = props;

		const context = useMediaPlayerContext("MediaPlayerVideo");
		const dispatch = useMediaDispatch();
		const mediaRefCallback = useMediaOwnerRef<HTMLVideoElement>(
			MediaActionTypes.MEDIA_ELEMENT_CHANGE_REQUEST,
		);
		const composedRef = useComposedRefs(
			ref,
			context.mediaRef,
			mediaRefCallback,
		);

		const onPlayToggle = React.useCallback(
			(event: React.MouseEvent<HTMLVideoElement>) => {
				props.onClick?.(event);

				if (event.defaultPrevented) return;

				const mediaElement = event.currentTarget;
				if (!mediaElement) return;

				dispatch({
					type: mediaElement.paused
						? MediaActionTypes.MEDIA_PLAY_REQUEST
						: MediaActionTypes.MEDIA_PAUSE_REQUEST,
				});
			},
			[dispatch, props.onClick],
		);

		const onContextMenu = React.useCallback(
			(event: React.MouseEvent<HTMLVideoElement>) => {
				event.preventDefault();
				props.onContextMenu?.(event);
			},
			[props.onContextMenu],
		);

		const VideoPrimitive = asChild ? Slot : "video";

		return (
			<VideoPrimitive
				aria-describedby={context.descriptionId}
				aria-labelledby={context.labelId}
				data-slot="media-player-video"
				{...videoProps}
				id={context.mediaId}
				ref={composedRef}
				onClick={onPlayToggle}
				onContextMenu={onContextMenu}
			/>
		);
	},
);

interface MediaPlayerAudioProps extends React.ComponentProps<"audio"> {
	asChild?: boolean;
}

function MediaPlayerAudio(props: MediaPlayerAudioProps) {
	const { asChild, ref, ...audioProps } = props;

	const context = useMediaPlayerContext("MediaPlayerAudio");
	const mediaRefCallback = useMediaOwnerRef<HTMLAudioElement>(
		MediaActionTypes.MEDIA_ELEMENT_CHANGE_REQUEST,
	);
	const composedRef = useComposedRefs(ref, context.mediaRef, mediaRefCallback);

	const AudioPrimitive = asChild ? Slot : "audio";

	return (
		<AudioPrimitive
			aria-describedby={context.descriptionId}
			aria-labelledby={context.labelId}
			data-slot="media-player-audio"
			{...audioProps}
			id={context.mediaId}
			ref={composedRef}
		/>
	);
}

interface MediaPlayerControlsProps extends React.ComponentProps<"div"> {
	asChild?: boolean;
	isUploadingOrFailed?: boolean;
	mainControlsVisible?: (arg: boolean) => void;
	/**
	 * The bar normally sits on top of video, so it scopes itself `dark` and its
	 * pieces resolve to near-white off the gray scale. "light" drops that scope
	 * for the one place the bar leaves the video: docked into the timeline
	 * card's white control row.
	 */
	tone?: "dark" | "light";
}

function MediaPlayerControls(props: MediaPlayerControlsProps) {
	const {
		asChild,
		className,
		isUploadingOrFailed,
		mainControlsVisible,
		tone = "dark",
		...controlsProps
	} = props;

	const context = useMediaPlayerContext("MediaPlayerControls");
	const isFullscreen = useMediaSelector(selectFullscreen);
	const controlsVisible = useStoreSelector((state) => state.controlsVisible);
	// Call the callback whenever controlsVisible changes
	useEffect(() => {
		if (typeof mainControlsVisible === "function") {
			mainControlsVisible(controlsVisible);
		}
	}, [mainControlsVisible, controlsVisible]);

	const ControlsPrimitive = asChild ? Slot : "div";

	if (isUploadingOrFailed) return null;

	return (
		<ControlsPrimitive
			data-disabled={context.disabled ? "" : undefined}
			data-media-player-controls=""
			data-slot="media-player-controls"
			data-state={isFullscreen ? "fullscreen" : "windowed"}
			data-visible={controlsVisible ? "" : undefined}
			dir={context.dir}
			className={cn(
				tone === "dark" && "dark",
				"pointer-events-none absolute right-0 bottom-0 left-0 z-50 flex items-center gap-2 px-4 py-3 opacity-0 transition-opacity duration-200 data-[visible]:pointer-events-auto data-[visible]:opacity-100 [:fullscreen_&]:px-6 [:fullscreen_&]:py-4",
				className,
			)}
			{...controlsProps}
		/>
	);
}

interface MediaPlayerLoadingProps extends React.ComponentProps<"output"> {
	delayMs?: number;
	asChild?: boolean;
}

function MediaPlayerLoading(props: MediaPlayerLoadingProps) {
	const {
		delayMs = 500,
		asChild,
		className,
		children,
		...loadingProps
	} = props;

	const isLoading = useMediaSelector(selectLoading);
	const isPaused = useMediaSelector(selectPaused);
	const hasPlayed = useMediaSelector(selectHasPlayed);

	const shouldShowLoading = isLoading && !isPaused;
	const shouldUseDelay = hasPlayed && shouldShowLoading;
	const loadingDelayMs = shouldUseDelay ? delayMs : 0;

	const [shouldRender, setShouldRender] = React.useState(false);
	const timeoutRef = React.useRef<NodeJS.Timeout | null>(null);

	React.useEffect(() => {
		if (timeoutRef.current) {
			clearTimeout(timeoutRef.current);
			timeoutRef.current = null;
		}

		if (shouldShowLoading) {
			if (loadingDelayMs > 0) {
				timeoutRef.current = setTimeout(() => {
					setShouldRender(true);
					timeoutRef.current = null;
				}, loadingDelayMs);
			} else {
				setShouldRender(true);
			}
		} else {
			setShouldRender(false);
		}

		return () => {
			if (timeoutRef.current) {
				clearTimeout(timeoutRef.current);
				timeoutRef.current = null;
			}
		};
	}, [shouldShowLoading, loadingDelayMs]);

	if (!shouldRender) return null;

	const LoadingPrimitive = asChild ? Slot : "output";

	return (
		<LoadingPrimitive
			aria-live="polite"
			data-slot="media-player-loading"
			{...loadingProps}
			className={cn(
				"flex absolute inset-0 z-50 justify-center items-center duration-200 pointer-events-none fade-in-0 animate-in",
				className,
			)}
		>
			<span className="flex justify-center items-center rounded-full size-12 bg-black/40 backdrop-blur-sm">
				<LogoSpinner className="w-6 h-auto animate-spin" />
			</span>
		</LoadingPrimitive>
	);
}

interface MediaPlayerErrorProps extends React.ComponentProps<"div"> {
	error?: MediaError | null;
	label?: string;
	description?: string;
	onRetry?: () => void;
	onReload?: () => void;
	asChild?: boolean;
}

function MediaPlayerError(props: MediaPlayerErrorProps) {
	const {
		error: errorProp,
		label,
		description,
		onRetry: onRetryProp,
		onReload: onReloadProp,
		asChild,
		className,
		children,
		...errorProps
	} = props;

	const context = useMediaPlayerContext("MediaPlayerError");
	const isFullscreen = useMediaSelector(selectFullscreen);
	const mediaError = useMediaSelector(selectError);

	const error = errorProp ?? mediaError;

	const labelId = React.useId();
	const descriptionId = React.useId();

	const [actionState, setActionState] = React.useState<{
		retryPending: boolean;
		reloadPending: boolean;
	}>({
		retryPending: false,
		reloadPending: false,
	});

	const onRetry = React.useCallback(() => {
		setActionState((prev) => ({ ...prev, retryPending: true }));

		requestAnimationFrame(() => {
			const mediaElement = context.mediaRef.current;
			if (!mediaElement) {
				setActionState((prev) => ({ ...prev, retryPending: false }));
				return;
			}

			if (onRetryProp) {
				onRetryProp();
			} else {
				const currentSrc = mediaElement.currentSrc ?? mediaElement.src;
				if (currentSrc) {
					mediaElement.load();
				}
			}

			setActionState((prev) => ({ ...prev, retryPending: false }));
		});
	}, [context.mediaRef, onRetryProp]);

	const onReload = React.useCallback(() => {
		setActionState((prev) => ({ ...prev, reloadPending: true }));

		requestAnimationFrame(() => {
			if (onReloadProp) {
				onReloadProp();
			} else {
				window.location.reload();
			}
		});
	}, [onReloadProp]);

	const errorLabel = React.useMemo(() => {
		if (label) return label;

		if (!error) return "Something went wrong";

		const labelMap: Record<number, string> = {
			[MediaError.MEDIA_ERR_ABORTED]: "Playback stopped",
			[MediaError.MEDIA_ERR_NETWORK]: "Video stopped loading",
			[MediaError.MEDIA_ERR_DECODE]: "This video can't play here",
			[MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED]: "This video can't play here",
		};

		return labelMap[error.code] ?? "Something went wrong";
	}, [label, error]);

	const errorDescription = React.useMemo(() => {
		if (description) return description;

		if (!error) return "Try again in a moment.";

		const descriptionMap: Record<number, string> = {
			[MediaError.MEDIA_ERR_ABORTED]:
				"Press play to pick up where you left off.",
			[MediaError.MEDIA_ERR_NETWORK]: "Check your connection and try again.",
			[MediaError.MEDIA_ERR_DECODE]: "Try another browser.",
			[MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED]: "Try another browser.",
		};

		return descriptionMap[error.code] ?? "Try again in a moment.";
	}, [description, error]);

	if (!error) return null;

	const ErrorPrimitive = asChild ? Slot : "div";

	return (
		<ErrorPrimitive
			role="alert"
			aria-describedby={descriptionId}
			aria-labelledby={labelId}
			aria-live="assertive"
			data-slot="media-player-error"
			data-state={isFullscreen ? "fullscreen" : "windowed"}
			{...errorProps}
			className={cn(
				"flex absolute inset-0 z-50 flex-col justify-center items-center text-white backdrop-blur-sm pointer-events-auto bg-black/80",
				className,
			)}
		>
			{children ?? (
				<div className="flex flex-col gap-4 items-center px-6 py-8 max-w-md text-center">
					<AlertTriangleIcon
						aria-hidden="true"
						className="text-red-400 size-6"
						strokeWidth={1.5}
					/>
					<div className="flex flex-col gap-1 text-center">
						<h3 id={labelId} className="font-medium text-title-sm">
							{errorLabel}
						</h3>
						<p
							id={descriptionId}
							className="leading-relaxed text-ui text-balance text-white/70"
						>
							{errorDescription}
						</p>
					</div>
					<div className="flex gap-2 items-center">
						<Button
							variant="dark"
							size="sm"
							onClick={onRetry}
							disabled={actionState.retryPending}
						>
							{actionState.retryPending ? (
								<Loader2Icon className="animate-spin size-3.5" />
							) : (
								<RefreshCcwIcon className="size-3.5" />
							)}
							Try again
						</Button>
						<Button
							variant="outline"
							size="sm"
							onClick={onReload}
							disabled={actionState.reloadPending}
						>
							{actionState.reloadPending ? (
								<Loader2Icon className="animate-spin size-3.5" />
							) : (
								<RotateCcwIcon className="size-3.5" />
							)}
							Reload page
						</Button>
					</div>
				</div>
			)}
		</ErrorPrimitive>
	);
}

interface MediaPlayerVolumeIndicatorProps
	extends React.ComponentProps<"output"> {
	asChild?: boolean;
}

function MediaPlayerVolumeIndicator(props: MediaPlayerVolumeIndicatorProps) {
	const { asChild, className, ...indicatorProps } = props;

	const mediaVolume = useMediaSelector(selectVolume);
	const mediaMuted = useMediaSelector(selectMuted);
	const mediaVolumeLevel = useMediaSelector(selectVolumeLevel);
	const volumeIndicatorVisible = useStoreSelector(
		(state) => state.volumeIndicatorVisible,
	);

	if (!volumeIndicatorVisible) return null;

	const effectiveVolume = mediaMuted ? 0 : mediaVolume;
	const volumePercentage = Math.round(effectiveVolume * 100);
	const barCount = VOLUME_INDICATOR_BARS.length;
	const activeBarCount = Math.ceil(effectiveVolume * barCount);

	const VolumeIndicatorPrimitive = asChild ? Slot : "output";

	return (
		<VolumeIndicatorPrimitive
			aria-live="polite"
			aria-label={`Volume ${mediaMuted ? "muted" : `${volumePercentage}%`}`}
			data-slot="media-player-volume-indicator"
			{...indicatorProps}
			className={cn(
				"flex absolute inset-0 z-50 justify-center items-start pt-6 pointer-events-none",
				className,
			)}
		>
			<div className="flex flex-col gap-2 items-center rounded-[10px] bg-black/60 px-4 py-2.5 text-white ring-1 ring-white/10 backdrop-blur-md animate-in fade-in-0 duration-150 motion-reduce:animate-none">
				<div className="flex gap-2 items-center">
					{mediaVolumeLevel === "off" || mediaMuted ? (
						<VolumeXIcon className="size-6" />
					) : mediaVolumeLevel === "high" ? (
						<Volume2Icon className="size-6" />
					) : (
						<Volume1Icon className="size-6" />
					)}
					<span className="text-ui font-medium tabular-nums">
						{mediaMuted ? "Muted" : `${volumePercentage}%`}
					</span>
				</div>
				<div className="flex gap-1 items-center">
					{VOLUME_INDICATOR_BARS.map((bar) => (
						<div
							key={bar.id}
							className={cn(
								"w-1.5 rounded-full transition-all duration-150",
								bar.position < activeBarCount && !mediaMuted
									? "scale-100 bg-white"
									: "scale-90 bg-white/30",
							)}
							style={{
								height: `${bar.height}px`,
								animationDelay: bar.animationDelay,
							}}
						/>
					))}
				</div>
			</div>
		</VolumeIndicatorPrimitive>
	);
}

interface MediaPlayerControlsOverlayProps extends React.ComponentProps<"div"> {
	asChild?: boolean;
}

function MediaPlayerControlsOverlay(props: MediaPlayerControlsOverlayProps) {
	const { asChild, className, ...overlayProps } = props;

	const isFullscreen = useMediaSelector(selectFullscreen);
	const controlsVisible = useStoreSelector((state) => state.controlsVisible);

	const OverlayPrimitive = asChild ? Slot : "div";

	return (
		<OverlayPrimitive
			data-slot="media-player-controls-overlay"
			data-state={isFullscreen ? "fullscreen" : "windowed"}
			data-visible={controlsVisible ? "" : undefined}
			{...overlayProps}
			className={cn(
				// Reaches above the bar so the seek track and markers keep contrast
				// on light frames.
				"absolute inset-x-0 bottom-0 -top-12 sm:-top-24 bg-[linear-gradient(to_top,rgb(0_0_0/0.72),rgb(0_0_0/0.38)_45%,transparent)] opacity-0 transition-opacity duration-200 pointer-events-none -z-10 data-[visible]:opacity-100",
				className,
			)}
		/>
	);
}

interface MediaPlayerPlayProps extends React.ComponentProps<typeof Button> {}

function MediaPlayerPlay(props: MediaPlayerPlayProps) {
	const { asChild, children, className, disabled, ...playButtonProps } = props;

	const context = useMediaPlayerContext("MediaPlayerPlay");
	const dispatch = useMediaDispatch();
	const mediaPaused = useMediaSelector(selectPaused);
	const mediaEnded = useMediaSelector(selectEnded);

	const isDisabled = disabled || context.disabled;
	const playLabel = mediaEnded ? "Replay" : mediaPaused ? "Play" : "Pause";

	const onPlayToggle = React.useCallback(
		(event: React.MouseEvent<HTMLButtonElement>) => {
			props.onClick?.(event);

			if (event.defaultPrevented) return;

			dispatch({
				type: mediaPaused
					? MediaActionTypes.MEDIA_PLAY_REQUEST
					: MediaActionTypes.MEDIA_PAUSE_REQUEST,
			});
		},
		[dispatch, props.onClick, mediaPaused],
	);

	return (
		<MediaPlayerTooltip tooltip={playLabel} shortcut="Space">
			<PlayerButton
				type="button"
				aria-controls={context.mediaId}
				aria-label={playLabel}
				data-disabled={isDisabled ? "" : undefined}
				data-slot="media-player-play-button"
				data-state={mediaPaused ? "off" : "on"}
				disabled={isDisabled}
				{...playButtonProps}
				variant="ghost"
				size="icon"
				className={cn(
					"size-8 [&_svg:not([class*='fill-'])]:fill-current",
					className,
				)}
				onClick={onPlayToggle}
			>
				{children ??
					(mediaEnded ? (
						<RotateCcwIcon className="fill-none" />
					) : mediaPaused ? (
						<PlayIcon />
					) : (
						<PauseIcon />
					))}
			</PlayerButton>
		</MediaPlayerTooltip>
	);
}

interface MediaPlayerSeekBackwardProps
	extends React.ComponentProps<typeof Button> {
	seconds?: number;
}

function MediaPlayerSeekBackward(props: MediaPlayerSeekBackwardProps) {
	const {
		seconds = SEEK_STEP_SHORT,
		asChild,
		children,
		className,
		disabled,
		...seekBackwardProps
	} = props;

	const context = useMediaPlayerContext("MediaPlayerSeekBackward");
	const dispatch = useMediaDispatch();
	const mediaCurrentTime = useMediaSelector(selectCurrentTime);

	const isDisabled = disabled || context.disabled;

	const onSeekBackward = React.useCallback(
		(event: React.MouseEvent<HTMLButtonElement>) => {
			props.onClick?.(event);

			if (event.defaultPrevented) return;

			dispatch({
				type: MediaActionTypes.MEDIA_SEEK_REQUEST,
				detail: Math.max(0, mediaCurrentTime - seconds),
			});
		},
		[dispatch, props.onClick, mediaCurrentTime, seconds],
	);

	return (
		<MediaPlayerTooltip
			tooltip={`Back ${seconds}s`}
			shortcut={context.isVideo ? ["←"] : ["Shift ←"]}
		>
			<PlayerButton
				type="button"
				aria-controls={context.mediaId}
				aria-label={`Back ${seconds} seconds`}
				data-disabled={isDisabled ? "" : undefined}
				data-slot="media-player-seek-backward"
				disabled={isDisabled}
				{...seekBackwardProps}
				variant="ghost"
				size="icon"
				className={cn("size-8", className)}
				onClick={onSeekBackward}
			>
				{children ?? <RewindIcon />}
			</PlayerButton>
		</MediaPlayerTooltip>
	);
}

interface MediaPlayerSeekForwardProps
	extends React.ComponentProps<typeof Button> {
	seconds?: number;
}

function MediaPlayerSeekForward(props: MediaPlayerSeekForwardProps) {
	const {
		seconds = SEEK_STEP_LONG,
		asChild,
		children,
		className,
		disabled,
		...seekForwardProps
	} = props;

	const context = useMediaPlayerContext("MediaPlayerSeekForward");
	const dispatch = useMediaDispatch();
	const mediaCurrentTime = useMediaSelector(selectCurrentTime);
	const [, seekableEnd] = useMediaSelector(selectSeekable);
	const mediaEnded = useMediaSelector(selectEnded);
	const isDisabled = disabled || context.disabled || mediaEnded;

	const onSeekForward = React.useCallback(
		(event: React.MouseEvent<HTMLButtonElement>) => {
			props.onClick?.(event);

			if (event.defaultPrevented) return;

			const media = document.getElementById(context.mediaId);
			dispatch({
				type: MediaActionTypes.MEDIA_SEEK_REQUEST,
				detail: Math.min(
					media instanceof HTMLMediaElement
						? seekLength(media, seekableEnd ?? Number.POSITIVE_INFINITY)
						: (seekableEnd ?? Number.POSITIVE_INFINITY),
					mediaCurrentTime + seconds,
				),
			});
		},
		[
			dispatch,
			props.onClick,
			mediaCurrentTime,
			seekableEnd,
			seconds,
			context.mediaId,
		],
	);

	return (
		<MediaPlayerTooltip
			tooltip={`Forward ${seconds}s`}
			shortcut={context.isVideo ? ["→"] : ["Shift →"]}
		>
			<PlayerButton
				type="button"
				aria-controls={context.mediaId}
				aria-label={`Forward ${seconds} seconds`}
				data-disabled={isDisabled ? "" : undefined}
				data-slot="media-player-seek-forward"
				disabled={isDisabled}
				{...seekForwardProps}
				variant="ghost"
				size="icon"
				className={cn("size-8", className)}
				onClick={onSeekForward}
			>
				{children ?? <FastForwardIcon />}
			</PlayerButton>
		</MediaPlayerTooltip>
	);
}

interface SeekState {
	isHovering: boolean;
	pendingSeekTime: number | null;
	hasInitialPosition: boolean;
}

interface MediaPlayerSeekProps
	extends React.ComponentProps<typeof SliderPrimitive.Root> {
	withTime?: boolean;
	withoutChapter?: boolean;
	withoutTooltip?: boolean;
	fallbackDuration?: number | null;
	expectedDuration?: number | null;
	pendingFrom?: number | null;
	heldSeekTime?: number | null;
	tooltipThumbnailSrc?: string | ((time: number) => string | undefined | null);
	tooltipTimeVariant?: "current" | "progress";
	tooltipSideOffset?: number;
	tooltipCollisionBoundary?: Element | Element[];
	tooltipCollisionPadding?:
		| number
		| Partial<Record<"top" | "right" | "bottom" | "left", number>>;
}

function MediaPlayerSeek(props: MediaPlayerSeekProps) {
	const {
		withTime = false,
		withoutChapter = false,
		withoutTooltip = false,
		fallbackDuration,
		expectedDuration,
		pendingFrom,
		heldSeekTime,
		tooltipTimeVariant = "current",
		tooltipThumbnailSrc,
		tooltipSideOffset,
		tooltipCollisionPadding = SEEK_COLLISION_PADDING,
		tooltipCollisionBoundary,
		className,
		disabled,
		onKeyDown: onKeyDownProp,
		...seekProps
	} = props;

	const context = useMediaPlayerContext(SEEK_NAME);
	const store = useStoreContext(SEEK_NAME);
	const dispatch = useMediaDispatch();
	const mediaCurrentTime = useMediaSelector(selectCurrentTime);
	const mediaDuration = useMediaSelector(selectDuration);
	const [seekableStart = 0, seekableEnd = 0] = useMediaSelector(selectSeekable);
	const mediaBuffered = useMediaSelector(selectBuffered);
	const mediaEnded = useMediaSelector(selectEnded);

	const chapterCues = useMediaSelector(selectChaptersCues);
	const mediaPreviewTime = useMediaSelector(selectPreviewTime);
	const mediaPreviewImage = useMediaSelector(selectPreviewImage);
	const mediaPreviewCoords = useMediaSelector(selectPreviewCoords);

	const seekRef = React.useRef<HTMLDivElement>(null);
	const tooltipRef = React.useRef<HTMLDivElement>(null);
	const justCommittedRef = React.useRef<boolean>(false);

	const hoverTimeRef = React.useRef(0);
	const tooltipXRef = React.useRef(0);
	const tooltipYRef = React.useRef(0);
	const seekRectRef = React.useRef<DOMRect | null>(null);
	const collisionDataRef = React.useRef<{
		padding: { top: number; right: number; bottom: number; left: number };
		boundaries: Element[];
	} | null>(null);

	const [seekState, setSeekState] = React.useState<SeekState>({
		isHovering: false,
		pendingSeekTime: null,
		hasInitialPosition: false,
	});

	const rafIdRef = React.useRef<number | null>(null);
	const seekThrottleRef = React.useRef<number | null>(null);
	const hoverTimeoutRef = React.useRef<number | null>(null);
	const lastPointerXRef = React.useRef<number>(0);
	const lastPointerYRef = React.useRef<number>(0);
	const previewDebounceRef = React.useRef<number | null>(null);
	const pointerEnterTimeRef = React.useRef<number>(0);
	const horizontalMovementRef = React.useRef<number>(0);
	const verticalMovementRef = React.useRef<number>(0);
	const lastSeekCommitTimeRef = React.useRef<number>(0);

	const timeCache = React.useRef<Map<number, string>>(new Map());
	const resolvedDuration = React.useMemo(() => {
		const mediaValues = [mediaDuration, seekableEnd].filter(
			(d) => Number.isFinite(d) && d > 0,
		);
		let resolved = 0;
		if (mediaValues.length > 0) resolved = Math.max(...mediaValues);
		else if (
			fallbackDuration != null &&
			Number.isFinite(fallbackDuration) &&
			fallbackDuration > 0
		)
			resolved = fallbackDuration;
		return expectedDuration != null &&
			Number.isFinite(expectedDuration) &&
			expectedDuration > resolved
			? expectedDuration
			: resolved;
	}, [fallbackDuration, expectedDuration, mediaDuration, seekableEnd]);
	const lastKnownDurationRef = React.useRef(resolvedDuration);

	React.useEffect(() => {
		if (resolvedDuration > 0) {
			lastKnownDurationRef.current = resolvedDuration;
		}
	}, [resolvedDuration]);

	const effectiveDuration =
		resolvedDuration > 0 ? resolvedDuration : lastKnownDurationRef.current;

	const displayValue = seekState.pendingSeekTime ?? mediaCurrentTime;

	const isDisabled = disabled || context.disabled;
	const tooltipDisabled =
		withoutTooltip || context.withoutTooltip || store.getState().menuOpen;

	const currentTooltipSideOffset =
		tooltipSideOffset ?? context.tooltipSideOffset;

	const getCachedTime = React.useCallback((time: number, duration: number) => {
		const roundedTime = Math.floor(time);
		const key = roundedTime + duration * 10000;

		if (timeCache.current.has(key)) {
			return timeCache.current.get(key) as string;
		}

		const formatted = timeUtils.formatTime(time, duration);
		timeCache.current.set(key, formatted);

		if (timeCache.current.size > 100) {
			timeCache.current.clear();
		}

		return formatted;
	}, []);

	const currentTime = getCachedTime(displayValue, effectiveDuration);
	const duration = getCachedTime(effectiveDuration, effectiveDuration);
	const remainingTime = getCachedTime(
		effectiveDuration - displayValue,
		effectiveDuration,
	);

	const onCollisionDataUpdate = React.useCallback(() => {
		if (collisionDataRef.current) return collisionDataRef.current;

		const padding =
			typeof tooltipCollisionPadding === "number"
				? {
						top: tooltipCollisionPadding,
						right: tooltipCollisionPadding,
						bottom: tooltipCollisionPadding,
						left: tooltipCollisionPadding,
					}
				: { top: 0, right: 0, bottom: 0, left: 0, ...tooltipCollisionPadding };

		const boundaries = tooltipCollisionBoundary
			? Array.isArray(tooltipCollisionBoundary)
				? tooltipCollisionBoundary
				: [tooltipCollisionBoundary]
			: ([context.rootRef.current].filter(Boolean) as Element[]);

		collisionDataRef.current = { padding, boundaries };
		return collisionDataRef.current;
	}, [tooltipCollisionPadding, tooltipCollisionBoundary, context.rootRef]);

	const getCurrentChapterCue = React.useCallback(
		(time: number) => {
			if (withoutChapter || chapterCues.length === 0) return null;
			return chapterCues.find((c) => time >= c.startTime && time < c.endTime);
		},
		[chapterCues, withoutChapter],
	);

	const getThumbnail = React.useCallback(
		(time: number) => {
			if (tooltipDisabled) return null;

			if (tooltipThumbnailSrc) {
				const src =
					typeof tooltipThumbnailSrc === "function"
						? tooltipThumbnailSrc(time)
						: tooltipThumbnailSrc;
				if (!src) return null;
				return { src, coords: null };
			}

			if (
				mediaPreviewTime !== undefined &&
				Math.abs(time - mediaPreviewTime) < 0.1 &&
				mediaPreviewImage
			) {
				return {
					src: mediaPreviewImage,
					coords: mediaPreviewCoords ?? null,
				};
			}

			return null;
		},
		[
			tooltipThumbnailSrc,
			mediaPreviewTime,
			mediaPreviewImage,
			mediaPreviewCoords,
			tooltipDisabled,
		],
	);

	const onPreviewUpdate = React.useCallback(
		(time: number) => {
			if (tooltipDisabled) return;

			if (previewDebounceRef.current) {
				cancelAnimationFrame(previewDebounceRef.current);
			}

			previewDebounceRef.current = requestAnimationFrame(() => {
				dispatch({
					type: MediaActionTypes.MEDIA_PREVIEW_REQUEST,
					detail: time,
				});
				previewDebounceRef.current = null;
			});
		},
		[dispatch, tooltipDisabled],
	);

	const onTooltipPositionUpdate = React.useCallback(
		(clientX: number) => {
			if (!seekRef.current) return;

			const tooltipWidth =
				tooltipRef.current?.offsetWidth ?? SEEK_TOOLTIP_WIDTH_FALLBACK;

			let x = clientX;
			const y = seekRectRef.current?.top ?? 0;

			const collisionData = onCollisionDataUpdate();
			const halfTooltipWidth = tooltipWidth / 2;

			let minLeft = 0;
			let maxRight = window.innerWidth;

			for (const boundary of collisionData.boundaries) {
				const boundaryRect = boundary.getBoundingClientRect();
				minLeft = Math.max(
					minLeft,
					boundaryRect.left + collisionData.padding.left,
				);
				maxRight = Math.min(
					maxRight,
					boundaryRect.right - collisionData.padding.right,
				);
			}

			if (x - halfTooltipWidth < minLeft) {
				x = minLeft + halfTooltipWidth;
			} else if (x + halfTooltipWidth > maxRight) {
				x = maxRight - halfTooltipWidth;
			}

			const viewportPadding = SEEK_COLLISION_PADDING;
			if (x - halfTooltipWidth < viewportPadding) {
				x = viewportPadding + halfTooltipWidth;
			} else if (x + halfTooltipWidth > window.innerWidth - viewportPadding) {
				x = window.innerWidth - viewportPadding - halfTooltipWidth;
			}

			tooltipXRef.current = x;
			tooltipYRef.current = y;

			if (tooltipRef.current) {
				tooltipRef.current.style.setProperty(SEEK_TOOLTIP_X, `${x}px`);
				tooltipRef.current.style.setProperty(SEEK_TOOLTIP_Y, `${y}px`);
			}

			if (!seekState.hasInitialPosition) {
				setSeekState((prev) => ({ ...prev, hasInitialPosition: true }));
			}
		},
		[onCollisionDataUpdate, seekState.hasInitialPosition],
	);

	const onHoverProgressUpdate = React.useCallback(() => {
		if (!seekRef.current || effectiveDuration <= 0) return;

		const hoverPercent = Math.min(
			100,
			(hoverTimeRef.current / effectiveDuration) * 100,
		);
		seekRef.current.style.setProperty(
			SEEK_HOVER_PERCENT,
			`${hoverPercent.toFixed(4)}%`,
		);
	}, [effectiveDuration]);

	React.useEffect(() => {
		if (seekState.pendingSeekTime !== null) {
			const diff = Math.abs(mediaCurrentTime - seekState.pendingSeekTime);
			if (diff < 0.5) {
				setSeekState((prev) => ({ ...prev, pendingSeekTime: null }));
			}
		}
	}, [mediaCurrentTime, seekState.pendingSeekTime]);

	const previousHeldSeekRef = React.useRef(heldSeekTime);
	React.useEffect(() => {
		const previous = previousHeldSeekRef.current;
		previousHeldSeekRef.current = heldSeekTime;
		if (previous != null && heldSeekTime == null) {
			setSeekState((prev) => ({ ...prev, pendingSeekTime: null }));
		}
	}, [heldSeekTime]);

	React.useEffect(() => {
		if (!seekState.isHovering || tooltipDisabled) return;

		function onScroll() {
			setSeekState((prev) => ({
				...prev,
				isHovering: false,
				hasInitialPosition: false,
			}));
			dispatch({
				type: MediaActionTypes.MEDIA_PREVIEW_REQUEST,
				detail: undefined,
			});
		}

		document.addEventListener("scroll", onScroll, { passive: true });
		return () => {
			document.removeEventListener("scroll", onScroll);
		};
	}, [dispatch, seekState.isHovering, tooltipDisabled]);

	const bufferedProgress = React.useMemo(() => {
		if (mediaBuffered.length === 0 || effectiveDuration <= 0) return 0;

		if (mediaEnded) return 1;

		const containingRange = mediaBuffered.find(
			([start, end]) => start <= mediaCurrentTime && mediaCurrentTime <= end,
		);

		if (containingRange) {
			return Math.min(1, containingRange[1] / effectiveDuration);
		}

		return Math.min(1, seekableStart / effectiveDuration);
	}, [
		effectiveDuration,
		mediaBuffered,
		mediaCurrentTime,
		mediaEnded,
		seekableStart,
	]);

	const onPointerEnter = React.useCallback(() => {
		if (seekRef.current) {
			seekRectRef.current = seekRef.current.getBoundingClientRect();
		}

		collisionDataRef.current = null;
		pointerEnterTimeRef.current = Date.now();
		horizontalMovementRef.current = 0;
		verticalMovementRef.current = 0;

		if (effectiveDuration > 0) {
			if (hoverTimeoutRef.current) {
				clearTimeout(hoverTimeoutRef.current);
			}

			if (!tooltipDisabled) {
				if (lastPointerXRef.current && seekRectRef.current) {
					const clientX = Math.max(
						seekRectRef.current.left,
						Math.min(lastPointerXRef.current, seekRectRef.current.right),
					);
					onTooltipPositionUpdate(clientX);
				}
			}
		}
	}, [effectiveDuration, onTooltipPositionUpdate, tooltipDisabled]);

	const onPointerLeave = React.useCallback(() => {
		if (hoverTimeoutRef.current) {
			clearTimeout(hoverTimeoutRef.current);
			hoverTimeoutRef.current = null;
		}
		if (rafIdRef.current) {
			cancelAnimationFrame(rafIdRef.current);
			rafIdRef.current = null;
		}
		if (previewDebounceRef.current) {
			cancelAnimationFrame(previewDebounceRef.current);
			previewDebounceRef.current = null;
		}

		setSeekState((prev) => ({
			...prev,
			isHovering: false,
			hasInitialPosition: false,
		}));

		justCommittedRef.current = false;
		seekRectRef.current = null;
		collisionDataRef.current = null;

		pointerEnterTimeRef.current = 0;
		horizontalMovementRef.current = 0;
		verticalMovementRef.current = 0;
		lastPointerXRef.current = 0;
		lastPointerYRef.current = 0;
		lastSeekCommitTimeRef.current = 0;

		if (!tooltipDisabled) {
			dispatch({
				type: MediaActionTypes.MEDIA_PREVIEW_REQUEST,
				detail: undefined,
			});
		}
	}, [dispatch, tooltipDisabled]);

	const onPointerMove = React.useCallback(
		(event: React.PointerEvent<HTMLDivElement>) => {
			if (effectiveDuration <= 0) return;

			if (!seekRectRef.current && seekRef.current) {
				seekRectRef.current = seekRef.current.getBoundingClientRect();
			}

			if (!seekRectRef.current) return;

			const currentX = event.clientX;
			const currentY = event.clientY;

			if (lastPointerXRef.current !== 0 && lastPointerYRef.current !== 0) {
				const deltaX = Math.abs(currentX - lastPointerXRef.current);
				const deltaY = Math.abs(currentY - lastPointerYRef.current);

				horizontalMovementRef.current += deltaX;
				verticalMovementRef.current += deltaY;
			}

			lastPointerXRef.current = currentX;
			lastPointerYRef.current = currentY;

			if (rafIdRef.current) {
				cancelAnimationFrame(rafIdRef.current);
			}

			rafIdRef.current = requestAnimationFrame(() => {
				const wasJustCommitted = justCommittedRef.current;
				if (wasJustCommitted) {
					justCommittedRef.current = false;
				}

				const seekRect = seekRectRef.current;
				if (!seekRect) {
					rafIdRef.current = null;
					return;
				}

				const clientX = lastPointerXRef.current;
				const offsetXOnSeekBar = Math.max(
					0,
					Math.min(clientX - seekRect.left, seekRect.width),
				);
				const relativeX = offsetXOnSeekBar / seekRect.width;
				const calculatedHoverTime = relativeX * effectiveDuration;

				hoverTimeRef.current = calculatedHoverTime;

				onHoverProgressUpdate();

				const wasHovering = seekState.isHovering;
				const isCurrentlyHovering =
					clientX >= seekRect.left && clientX <= seekRect.right;

				const timeHovering = Date.now() - pointerEnterTimeRef.current;
				const totalMovement =
					horizontalMovementRef.current + verticalMovementRef.current;
				const horizontalRatio =
					totalMovement > 0 ? horizontalMovementRef.current / totalMovement : 0;

				const timeSinceSeekCommit = Date.now() - lastSeekCommitTimeRef.current;
				const isInSeekCooldown = timeSinceSeekCommit < 300;

				const shouldShowTooltip =
					!wasJustCommitted &&
					!isInSeekCooldown &&
					(timeHovering > 150 ||
						horizontalRatio > 0.6 ||
						(totalMovement < 10 && timeHovering > 50));

				if (
					!wasHovering &&
					isCurrentlyHovering &&
					shouldShowTooltip &&
					!tooltipDisabled
				) {
					setSeekState((prev) => ({ ...prev, isHovering: true }));
				}

				if (!tooltipDisabled) {
					onPreviewUpdate(calculatedHoverTime);

					if (isCurrentlyHovering && (wasHovering || shouldShowTooltip)) {
						onTooltipPositionUpdate(clientX);
					}
				}

				rafIdRef.current = null;
			});
		},
		[
			onPreviewUpdate,
			onTooltipPositionUpdate,
			onHoverProgressUpdate,
			effectiveDuration,
			seekState.isHovering,
			tooltipDisabled,
		],
	);

	const onSeek = React.useCallback(
		(value: number[]) => {
			const time = value[0] ?? 0;

			setSeekState((prev) => ({ ...prev, pendingSeekTime: time }));

			if (!store.getState().dragging) {
				store.setState("dragging", true);
			}

			if (seekThrottleRef.current) {
				cancelAnimationFrame(seekThrottleRef.current);
			}

			seekThrottleRef.current = requestAnimationFrame(() => {
				dispatch({
					type: MediaActionTypes.MEDIA_SEEK_REQUEST,
					detail: time,
				});
				seekThrottleRef.current = null;
			});
		},
		[dispatch, store.getState, store.setState],
	);

	const onSeekCommit = React.useCallback(
		(value: number[]) => {
			const time = value[0] ?? 0;

			if (seekThrottleRef.current) {
				cancelAnimationFrame(seekThrottleRef.current);
				seekThrottleRef.current = null;
			}

			if (hoverTimeoutRef.current) {
				clearTimeout(hoverTimeoutRef.current);
				hoverTimeoutRef.current = null;
			}
			if (rafIdRef.current) {
				cancelAnimationFrame(rafIdRef.current);
				rafIdRef.current = null;
			}
			if (previewDebounceRef.current) {
				cancelAnimationFrame(previewDebounceRef.current);
				previewDebounceRef.current = null;
			}

			setSeekState((prev) => ({
				...prev,
				pendingSeekTime: time,
				isHovering: false,
				hasInitialPosition: false,
			}));

			justCommittedRef.current = true;
			collisionDataRef.current = null;
			lastSeekCommitTimeRef.current = Date.now();

			// Reset movement tracking after seek commit
			pointerEnterTimeRef.current = Date.now();
			horizontalMovementRef.current = 0;
			verticalMovementRef.current = 0;

			if (store.getState().dragging) {
				store.setState("dragging", false);
			}

			dispatch({
				type: MediaActionTypes.MEDIA_SEEK_REQUEST,
				detail: time,
			});

			dispatch({
				type: MediaActionTypes.MEDIA_PREVIEW_REQUEST,
				detail: undefined,
			});
		},
		[dispatch, store.getState, store.setState],
	);

	// The slider's step is fine-grained for smooth drags, so the keys seek in
	// whole steps here before the slider applies its own.
	const onSeekKeyDown = React.useCallback(
		(event: React.KeyboardEvent<HTMLDivElement>) => {
			onKeyDownProp?.(event);
			if (event.defaultPrevented || hasBrowserShortcutModifier(event)) return;

			const media = context.mediaRef.current;
			const current = media?.currentTime ?? displayValue;
			const end = media
				? seekLength(media, effectiveDuration)
				: effectiveDuration;
			const shortStep = event.shiftKey ? SEEK_STEP_LONG : SEEK_STEP_SHORT;

			let target: number;
			switch (event.key) {
				case "ArrowRight":
				case "ArrowUp":
					target = current + shortStep;
					break;
				case "ArrowLeft":
				case "ArrowDown":
					target = current - shortStep;
					break;
				case "PageUp":
					target = current + SEEK_STEP_LONG;
					break;
				case "PageDown":
					target = current - SEEK_STEP_LONG;
					break;
				case "Home":
					target = seekableStart;
					break;
				case "End":
					target = end;
					break;
				default:
					return;
			}

			event.preventDefault();
			const time = Math.max(seekableStart, Math.min(end, target));
			dispatch({ type: MediaActionTypes.MEDIA_SEEK_REQUEST, detail: time });
		},
		[
			onKeyDownProp,
			context.mediaRef,
			displayValue,
			effectiveDuration,
			seekableStart,
			dispatch,
		],
	);

	React.useEffect(() => {
		return () => {
			if (seekThrottleRef.current) {
				cancelAnimationFrame(seekThrottleRef.current);
			}
			if (hoverTimeoutRef.current) {
				clearTimeout(hoverTimeoutRef.current);
			}
			if (rafIdRef.current) {
				cancelAnimationFrame(rafIdRef.current);
			}
			if (previewDebounceRef.current) {
				cancelAnimationFrame(previewDebounceRef.current);
			}
		};
	}, []);

	const currentChapterCue = getCurrentChapterCue(hoverTimeRef.current);
	const thumbnail = getThumbnail(hoverTimeRef.current);
	const hoverTime = getCachedTime(hoverTimeRef.current, effectiveDuration);

	const chapterSeparators = React.useMemo(() => {
		if (withoutChapter || chapterCues.length <= 1 || effectiveDuration <= 0) {
			return null;
		}

		return chapterCues.slice(1).map((chapterCue, index) => {
			const position = (chapterCue.startTime / effectiveDuration) * 100;

			return (
				<div
					key={`chapter-${index}-${chapterCue.startTime}`}
					role="presentation"
					aria-hidden="true"
					data-slot="media-player-seek-chapter-separator"
					className="absolute top-0 h-full bg-black/40"
					style={{
						width: "2px",
						left: `${position}%`,
						transform: "translateX(-50%)",
					}}
				/>
			);
		});
	}, [chapterCues, effectiveDuration, withoutChapter]);

	const spriteStyle = React.useMemo<React.CSSProperties>(() => {
		if (!thumbnail?.coords || !thumbnail?.src) {
			return {};
		}

		const coordX = thumbnail.coords[0];
		const coordY = thumbnail.coords[1];

		const spriteWidth = Number.parseFloat(thumbnail.coords[2] ?? "0");
		const spriteHeight = Number.parseFloat(thumbnail.coords[3] ?? "0");

		const scaleX = spriteWidth > 0 ? SPRITE_CONTAINER_WIDTH / spriteWidth : 1;
		const scaleY =
			spriteHeight > 0 ? SPRITE_CONTAINER_HEIGHT / spriteHeight : 1;
		const scale = Math.min(scaleX, scaleY);

		return {
			width: `${spriteWidth}px`,
			height: `${spriteHeight}px`,
			backgroundImage: `url(${thumbnail.src})`,
			backgroundPosition: `-${coordX}px -${coordY}px`,
			backgroundRepeat: "no-repeat",
			transform: `scale(${scale})`,
			transformOrigin: "top left",
		};
	}, [thumbnail?.coords, thumbnail?.src]);

	const SeekSlider = (
		<div data-slot="media-player-seek-container" className="relative w-full">
			<SliderPrimitive.Root
				aria-controls={context.mediaId}
				data-hovering={seekState.isHovering ? "" : undefined}
				data-slider=""
				data-slot="media-player-seek"
				disabled={isDisabled}
				{...seekProps}
				ref={seekRef}
				min={seekableStart}
				max={effectiveDuration}
				step={0.01}
				className={cn(
					"group/seek flex relative items-center w-full select-none touch-none data-[disabled]:pointer-events-none data-[disabled]:opacity-50",
					className,
				)}
				value={[displayValue]}
				onValueChange={onSeek}
				onValueCommit={onSeekCommit}
				onKeyDown={onSeekKeyDown}
				onPointerEnter={onPointerEnter}
				onPointerLeave={onPointerLeave}
				onPointerMove={onPointerMove}
			>
				<SliderPrimitive.Track className="overflow-hidden relative w-full h-1 rounded-full grow bg-white/25 shadow-[0_0_0_0.5px_rgb(0_0_0/0.3)] transition-[height] duration-150 ease-snap motion-reduce:transition-none group-hover/seek:h-1.5 group-data-[hovering]/seek:h-1.5">
					<div
						data-slot="media-player-seek-buffered"
						className="absolute h-full bg-white/35 will-change-[width]"
						style={{
							width: `${bufferedProgress * 100}%`,
						}}
					/>
					{pendingFrom != null &&
						effectiveDuration > 0 &&
						pendingFrom < effectiveDuration && (
							<div
								data-slot="media-player-seek-pending"
								className="absolute inset-y-0 right-0 animate-pulse bg-[repeating-linear-gradient(135deg,rgb(255_255_255/0.28)_0_4px,transparent_4px_8px)]"
								style={{
									left: `${(Math.max(0, pendingFrom) / effectiveDuration) * 100}%`,
								}}
							/>
						)}
					<SliderPrimitive.Range className="player-brand-range absolute h-full bg-white will-change-[width]" />
					{seekState.isHovering && effectiveDuration > 0 && (
						<div
							data-slot="media-player-seek-hover-range"
							className="absolute h-full bg-white/70 will-change-[width,opacity]"
							style={{
								width: `var(${SEEK_HOVER_PERCENT}, 0%)`,
								transition: "opacity 150ms ease-out",
							}}
						/>
					)}
					{chapterSeparators}
				</SliderPrimitive.Track>
				<SliderPrimitive.Thumb
					aria-label="Seek"
					aria-valuetext={`${currentTime} of ${duration}`}
					className="player-brand-thumb focus-ring relative z-10 block size-3 shrink-0 rounded-full bg-white shadow-sm scale-0 transition-transform duration-150 ease-snap motion-reduce:transition-none will-change-transform group-hover/seek:scale-100 group-focus-within/seek:scale-100 group-data-[hovering]/seek:scale-100 [@media(pointer:coarse)]:scale-100 disabled:pointer-events-none disabled:opacity-50"
				/>
			</SliderPrimitive.Root>
			{!withoutTooltip &&
				!context.withoutTooltip &&
				seekState.isHovering &&
				effectiveDuration > 0 && (
					<MediaPlayerPortal>
						<div
							ref={tooltipRef}
							className="pointer-events-none z-50 [backface-visibility:hidden] [contain:layout_style] [transition:opacity_150ms_ease-in-out]"
							style={{
								position: "fixed" as const,
								left: `var(${SEEK_TOOLTIP_X}, 0rem)`,
								top: `var(${SEEK_TOOLTIP_Y}, 0rem)`,
								transform: `translateX(-50%) translateY(calc(-100% - ${currentTooltipSideOffset}px))`,
								visibility: seekState.hasInitialPosition ? "visible" : "hidden",
								opacity: seekState.hasInitialPosition ? 1 : 0,
							}}
						>
							<div
								className={cn(
									"flex flex-col items-center gap-1.5 rounded-md border border-white/10 bg-gray-12 text-foreground shadow-sm",
									thumbnail && "min-h-10",
									!thumbnail && currentChapterCue && "px-3 py-1.5",
								)}
							>
								{thumbnail?.src && (
									<div
										data-slot="media-player-seek-thumbnail"
										className="overflow-hidden rounded-md rounded-b-none"
										style={{
											width: `${SPRITE_CONTAINER_WIDTH}px`,
											height: `${SPRITE_CONTAINER_HEIGHT}px`,
										}}
									>
										{thumbnail.coords ? (
											<div style={spriteStyle} />
										) : (
											<img
												src={thumbnail.src}
												alt={`Preview at ${hoverTime}`}
												className="object-cover size-full"
											/>
										)}
									</div>
								)}
								{currentChapterCue && (
									<div
										data-slot="media-player-seek-chapter-title"
										className="text-xs text-center text-white line-clamp-2 max-w-48"
									>
										{currentChapterCue.text}
									</div>
								)}
								<div
									data-slot="media-player-seek-time"
									className={cn(
										"whitespace-nowrap text-center text-xs text-white tabular-nums",
										thumbnail && "pb-1.5",
										!(thumbnail || currentChapterCue) && "px-2.5 py-1",
									)}
								>
									{tooltipTimeVariant === "progress"
										? `${hoverTime} / ${duration}`
										: hoverTime}
								</div>
							</div>
						</div>
					</MediaPlayerPortal>
				)}
		</div>
	);

	if (withTime) {
		return (
			<div className="flex gap-2 items-center w-full">
				<span className="text-sm tabular-nums">{currentTime}</span>
				{SeekSlider}
				<span className="text-sm tabular-nums">{remainingTime}</span>
			</div>
		);
	}

	return SeekSlider;
}

interface MediaPlayerVolumeProps
	extends React.ComponentProps<typeof SliderPrimitive.Root> {
	asChild?: boolean;
	expandable?: boolean;
	enhancedAudioEnabled?: boolean;
	enhancedAudioMuted?: boolean;
	setEnhancedAudioMuted?: (muted: boolean) => void;
}

function MediaPlayerVolume(props: MediaPlayerVolumeProps) {
	const {
		asChild,
		expandable = false,
		enhancedAudioEnabled = false,
		enhancedAudioMuted,
		setEnhancedAudioMuted,
		className,
		disabled,
		...volumeProps
	} = props;

	const context = useMediaPlayerContext(VOLUME_NAME);
	const store = useStoreContext(VOLUME_NAME);
	const dispatch = useMediaDispatch();
	const mediaVolume = useMediaSelector(selectVolume);
	const mediaMuted = useMediaSelector(selectMuted);
	const mediaVolumeLevel = useMediaSelector(selectVolumeLevel);

	const sliderId = React.useId();
	const volumeTriggerId = React.useId();

	const isDisabled = disabled || context.disabled;

	const displayMuted = enhancedAudioEnabled
		? (enhancedAudioMuted ?? false)
		: mediaMuted;

	const resolvedVolumeLevel = enhancedAudioEnabled
		? displayMuted || mediaVolume === 0
			? "off"
			: mediaVolume >= 0.5
				? "high"
				: "low"
		: mediaVolumeLevel;

	const onMute = React.useCallback(() => {
		if (enhancedAudioEnabled && setEnhancedAudioMuted) {
			setEnhancedAudioMuted(!(enhancedAudioMuted ?? false));
			return;
		}

		dispatch({
			type: mediaMuted
				? MediaActionTypes.MEDIA_UNMUTE_REQUEST
				: MediaActionTypes.MEDIA_MUTE_REQUEST,
		});
	}, [
		dispatch,
		enhancedAudioEnabled,
		enhancedAudioMuted,
		mediaMuted,
		setEnhancedAudioMuted,
	]);

	const onVolumeChange = React.useCallback(
		(value: number[]) => {
			const volume = value[0] ?? 0;

			if (!store.getState().dragging) {
				store.setState("dragging", true);
			}

			dispatch({
				type: MediaActionTypes.MEDIA_VOLUME_REQUEST,
				detail: volume,
			});
		},
		[dispatch, store.getState, store.setState],
	);

	const onVolumeCommit = React.useCallback(
		(value: number[]) => {
			const volume = value[0] ?? 0;

			if (store.getState().dragging) {
				store.setState("dragging", false);
			}

			dispatch({
				type: MediaActionTypes.MEDIA_VOLUME_REQUEST,
				detail: volume,
			});
		},
		[dispatch, store],
	);

	const effectiveVolume = displayMuted ? 0 : mediaVolume;

	return (
		<div
			data-disabled={isDisabled ? "" : undefined}
			data-slot="media-player-volume-container"
			className={cn(
				"group flex items-center",
				expandable
					? "gap-0 group-focus-within:gap-2 group-hover:gap-1.5"
					: "gap-1.5",
				className,
			)}
		>
			<MediaPlayerTooltip
				tooltip={displayMuted ? "Unmute" : "Mute"}
				shortcut="M"
			>
				<PlayerButton
					id={volumeTriggerId}
					type="button"
					aria-controls={`${context.mediaId} ${sliderId}`}
					aria-label={displayMuted ? "Unmute" : "Mute"}
					data-slot="media-player-volume-trigger"
					data-state={displayMuted ? "on" : "off"}
					variant="ghost"
					size="icon"
					className="size-8"
					disabled={isDisabled}
					onClick={onMute}
				>
					{resolvedVolumeLevel === "off" ? (
						<VolumeXIcon />
					) : resolvedVolumeLevel === "high" ? (
						<Volume2Icon />
					) : (
						<Volume1Icon />
					)}
				</PlayerButton>
			</MediaPlayerTooltip>
			<SliderPrimitive.Root
				id={sliderId}
				aria-controls={context.mediaId}
				data-slider=""
				data-slot="media-player-volume"
				{...volumeProps}
				min={0}
				max={1}
				step={0.1}
				className={cn(
					"flex relative items-center select-none touch-none",
					expandable
						? "w-0 opacity-0 transition-[width,opacity] duration-200 ease-in-out group-focus-within:w-16 group-focus-within:opacity-100 group-hover:w-16 group-hover:opacity-100"
						: "w-16",
					className,
				)}
				disabled={isDisabled}
				value={[effectiveVolume]}
				onValueChange={onVolumeChange}
				onValueCommit={onVolumeCommit}
			>
				{/* Gray-scale rather than literal white/zinc so the slider follows
				    whatever tone the controls are scoped to. */}
				<SliderPrimitive.Track className="overflow-hidden relative w-full h-1 rounded-full grow bg-gray-8">
					<SliderPrimitive.Range className="absolute h-full bg-gray-12 will-change-[width]" />
				</SliderPrimitive.Track>
				<SliderPrimitive.Thumb
					aria-label="Volume"
					aria-valuetext={
						displayMuted ? "Muted" : `${Math.round(effectiveVolume * 100)}%`
					}
					className="focus-ring block size-2.5 shrink-0 rounded-full bg-gray-12 shadow-sm ring-ring/50 transition-[color,box-shadow] duration-150 will-change-transform hover:ring-4 disabled:pointer-events-none disabled:opacity-50"
				/>
			</SliderPrimitive.Root>
		</div>
	);
}

interface MediaPlayerTimeProps extends React.ComponentProps<"div"> {
	variant?: "progress" | "remaining" | "duration";
	asChild?: boolean;
	fallbackDuration?: number | null;
	expectedDuration?: number | null;
}

function MediaPlayerTime(props: MediaPlayerTimeProps) {
	const {
		variant = "progress",
		asChild,
		className,
		fallbackDuration,
		expectedDuration,
		...timeProps
	} = props;

	const context = useMediaPlayerContext("MediaPlayerTime");
	const mediaCurrentTime = useMediaSelector(selectCurrentTime);
	const mediaDuration = useMediaSelector(selectDuration);
	const [, seekableEnd = 0] = useMediaSelector(selectSeekable);
	const resolvedDuration = React.useMemo(() => {
		const mediaValues = [mediaDuration, seekableEnd].filter(
			(d) => Number.isFinite(d) && d > 0,
		);
		let resolved = 0;
		if (mediaValues.length > 0) resolved = Math.max(...mediaValues);
		else if (
			fallbackDuration != null &&
			Number.isFinite(fallbackDuration) &&
			fallbackDuration > 0
		)
			resolved = fallbackDuration;
		return expectedDuration != null &&
			Number.isFinite(expectedDuration) &&
			expectedDuration > resolved
			? expectedDuration
			: resolved;
	}, [fallbackDuration, expectedDuration, mediaDuration, seekableEnd]);
	const lastKnownDurationRef = React.useRef(resolvedDuration);

	React.useEffect(() => {
		if (resolvedDuration > 0) {
			lastKnownDurationRef.current = resolvedDuration;
		}
	}, [resolvedDuration]);

	const effectiveDuration =
		resolvedDuration > 0 ? resolvedDuration : lastKnownDurationRef.current;

	const times = React.useMemo(() => {
		if (variant === "remaining") {
			return {
				remaining: timeUtils.formatTime(
					effectiveDuration - mediaCurrentTime,
					effectiveDuration,
				),
			};
		}

		if (variant === "duration") {
			return {
				duration: timeUtils.formatTime(effectiveDuration, effectiveDuration),
			};
		}

		return {
			current: timeUtils.formatTime(mediaCurrentTime, effectiveDuration),
			duration: timeUtils.formatTime(effectiveDuration, effectiveDuration),
		};
	}, [variant, mediaCurrentTime, effectiveDuration]);

	const TimePrimitive = asChild ? Slot : "div";

	if (variant === "remaining" || variant === "duration") {
		return (
			<TimePrimitive
				data-slot="media-player-time"
				data-variant={variant}
				dir={context.dir}
				{...timeProps}
				className={cn("text-sm tabular-nums text-gray-12", className)}
			>
				{times[variant]}
			</TimePrimitive>
		);
	}

	return (
		<TimePrimitive
			data-slot="media-player-time"
			data-variant={variant}
			dir={context.dir}
			{...timeProps}
			className={cn(
				"flex gap-1 items-center text-sm text-gray-12 min-w-fit",
				className,
			)}
		>
			<span className="text-xs tabular-nums text-gray-12 min-w-fit md:text-base">
				{times.current}
			</span>
			<span
				className="text-xs tabular-nums text-gray-11 max-[359px]:hidden"
				aria-hidden="true"
			>
				/
			</span>
			<span className="text-xs tabular-nums text-gray-12 min-w-fit md:text-base max-[359px]:hidden">
				{times.duration}
			</span>
		</TimePrimitive>
	);
}

interface MediaPlayerPlaybackSpeedProps
	extends React.ComponentProps<typeof DropdownMenuTrigger>,
		React.ComponentProps<typeof Button>,
		Omit<React.ComponentProps<typeof DropdownMenu>, "dir">,
		Pick<React.ComponentProps<typeof DropdownMenuContent>, "sideOffset"> {
	speeds?: number[];
}

function MediaPlayerPlaybackSpeed(props: MediaPlayerPlaybackSpeedProps) {
	const {
		open,
		defaultOpen,
		onOpenChange: onOpenChangeProp,
		sideOffset = FLOATING_MENU_SIDE_OFFSET,
		speeds = SPEEDS,
		asChild,
		modal = false,
		className,
		disabled,
		...playbackSpeedProps
	} = props;

	const context = useMediaPlayerContext(PLAYBACK_SPEED_NAME);
	const store = useStoreContext(PLAYBACK_SPEED_NAME);
	const dispatch = useMediaDispatch();
	const mediaPlaybackRate = useMediaSelector(selectPlaybackRate);

	const isDisabled = disabled || context.disabled;

	const onPlaybackRateChange = React.useCallback(
		(rate: number) => {
			dispatch({
				type: MediaActionTypes.MEDIA_PLAYBACK_RATE_REQUEST,
				detail: rate,
			});
		},
		[dispatch],
	);

	const onOpenChange = React.useCallback(
		(open: boolean) => {
			store.setState("menuOpen", open);
			onOpenChangeProp?.(open);
		},
		[store.setState, onOpenChangeProp],
	);

	return (
		<DropdownMenu
			modal={modal}
			open={open}
			defaultOpen={defaultOpen}
			onOpenChange={onOpenChange}
		>
			<MediaPlayerTooltip tooltip="Playback speed" shortcut={["<", ">"]}>
				<DropdownMenuTrigger asChild>
					<PlayerButton
						type="button"
						aria-controls={context.mediaId}
						disabled={isDisabled}
						{...playbackSpeedProps}
						variant="ghost"
						size="icon"
						className={cn(
							"h-8 w-16 aria-[expanded=true]:bg-white/50",
							className,
						)}
					>
						{mediaPlaybackRate}×
					</PlayerButton>
				</DropdownMenuTrigger>
			</MediaPlayerTooltip>
			<DropdownMenuContent
				container={context.portalContainer}
				sideOffset={sideOffset}
				align="center"
				className="min-w-[var(--radix-dropdown-menu-trigger-width)] data-[side=top]:mb-3.5"
			>
				{speeds.map((speed) => (
					<DropdownMenuItem
						key={speed}
						className="justify-between"
						onSelect={() => onPlaybackRateChange(speed)}
					>
						{speed}×{mediaPlaybackRate === speed && <CheckIcon />}
					</DropdownMenuItem>
				))}
			</DropdownMenuContent>
		</DropdownMenu>
	);
}

interface MediaPlayerPlaybackSpeedDialProps {
	defaultSpeed?: number;
	fallbackDuration?: number | null;
	speeds?: number[];
	show?: boolean;
	className?: string;
	/**
	 * "overlay" sits the dial in its own layer just under the centred play
	 * ring. "inline" renders the dial alone so the caller can stack it with
	 * the ring in one centred column that scales with the frame.
	 */
	layout?: "overlay" | "inline";
}

function MediaPlayerPlaybackSpeedDial(
	props: MediaPlayerPlaybackSpeedDialProps,
) {
	const {
		defaultSpeed,
		fallbackDuration,
		speeds = SPEEDS,
		show = false,
		className,
		layout = "overlay",
	} = props;

	const dispatch = useMediaDispatch();
	const mediaPlaybackRate = useMediaSelector(selectPlaybackRate);
	const mediaDuration = useMediaSelector(selectDuration);
	const [, seekableEnd = 0] = useMediaSelector(selectSeekable);

	const [hovered, setHovered] = React.useState(false);
	const [pinned, setPinned] = React.useState(false);
	const [previewSpeed, setPreviewSpeed] = React.useState<number | null>(null);
	const dialRef = React.useRef<HTMLDivElement | null>(null);
	const listRef = React.useRef<HTMLDivElement | null>(null);
	const collapsedRef = React.useRef<HTMLButtonElement | null>(null);
	const restoreFocusRef = React.useRef(false);
	const open = hovered || pinned;

	// Touch devices have no hover, so allow tap-to-open with tap-away to close.
	React.useEffect(() => {
		if (!pinned) return;
		const handlePointerDown = (event: PointerEvent) => {
			if (!dialRef.current?.contains(event.target as Node)) {
				setPinned(false);
				setPreviewSpeed(null);
			}
		};
		document.addEventListener("pointerdown", handlePointerDown);
		return () => document.removeEventListener("pointerdown", handlePointerDown);
	}, [pinned]);

	// The collapsed button and the speed list replace each other, so focus
	// moves across with them instead of falling back to the page.
	React.useEffect(() => {
		if (pinned) {
			listRef.current
				?.querySelector<HTMLButtonElement>('[aria-pressed="true"]')
				?.focus();
		}
	}, [pinned]);

	React.useEffect(() => {
		if (!open && restoreFocusRef.current) {
			restoreFocusRef.current = false;
			collapsedRef.current?.focus();
		}
	}, [open]);

	React.useEffect(() => {
		if (!show) {
			setPinned(false);
			setHovered(false);
			setPreviewSpeed(null);
		}
	}, [show]);

	const effectiveDuration = React.useMemo(() => {
		const candidates = [mediaDuration, seekableEnd].filter(
			(value) => Number.isFinite(value) && value > 0,
		);
		if (candidates.length > 0) return Math.max(...candidates);
		if (fallbackDuration != null && fallbackDuration > 0)
			return fallbackDuration;
		return 0;
	}, [mediaDuration, seekableEnd, fallbackDuration]);

	const appliedDefaultRef = React.useRef(false);
	React.useEffect(() => {
		if (appliedDefaultRef.current) return;
		appliedDefaultRef.current = true;
		const normalized = normalizePlaybackSpeed(defaultSpeed);
		if (normalized !== 1) {
			dispatch({
				type: MediaActionTypes.MEDIA_PLAYBACK_RATE_REQUEST,
				detail: normalized,
			});
		}
	}, [defaultSpeed, dispatch]);

	const onSelectSpeed = React.useCallback(
		(rate: number) => {
			dispatch({
				type: MediaActionTypes.MEDIA_PLAYBACK_RATE_REQUEST,
				detail: rate,
			});
		},
		[dispatch],
	);

	const collapse = React.useCallback(() => {
		restoreFocusRef.current =
			dialRef.current?.contains(document.activeElement) ?? false;
		setPinned(false);
		setPreviewSpeed(null);
	}, []);

	const displaySpeed = previewSpeed ?? mediaPlaybackRate;
	const acceleratedDuration =
		effectiveDuration > 0 ? effectiveDuration / displaySpeed : 0;
	const showSavings = effectiveDuration > 0 && displaySpeed > 1;

	const dial = (
		<AnimatePresence>
			{show && (
				<motion.div
					ref={dialRef}
					data-slot="media-player-speed-dial"
					initial={{ opacity: 0, y: 6, scale: 0.94 }}
					animate={{ opacity: 1, y: 0, scale: 1 }}
					exit={{ opacity: 0, y: 6, scale: 0.94 }}
					transition={{
						type: "spring",
						stiffness: 520,
						damping: 34,
						mass: 0.7,
					}}
					onHoverStart={() => setHovered(true)}
					onHoverEnd={() => {
						setHovered(false);
						setPreviewSpeed(null);
					}}
					onKeyDown={(event) => {
						if (event.key === "Escape" && pinned) {
							event.stopPropagation();
							collapse();
						}
					}}
					onBlur={(event) => {
						if (
							pinned &&
							!event.currentTarget.contains(event.relatedTarget as Node | null)
						) {
							setPinned(false);
							setPreviewSpeed(null);
						}
					}}
					style={{ willChange: "transform" }}
					className={cn("pointer-events-auto select-none", className)}
				>
					<motion.div
						layout
						transition={{
							type: "spring",
							stiffness: 480,
							damping: 38,
							mass: 0.7,
						}}
						className="flex flex-col gap-0.5 sm:gap-1 items-center p-1 sm:p-1.5 rounded-xl sm:rounded-2xl ring-1 shadow-lg sm:shadow-xl bg-black/70 backdrop-blur-md text-white ring-white/10"
					>
						<div className="flex justify-center items-center px-0.5 sm:px-1 min-h-8">
							<AnimatePresence mode="popLayout" initial={false}>
								{open ? (
									// biome-ignore lint/a11y/useSemanticElements: an animated popover of speed buttons, not a form group.
									<motion.div
										key="speeds"
										ref={listRef}
										role="group"
										aria-label="Playback speed"
										layout="position"
										initial={{ opacity: 0 }}
										animate={{ opacity: 1 }}
										exit={{ opacity: 0 }}
										transition={{ duration: 0.13, ease: "easeOut" }}
										className="flex gap-0 sm:gap-0.5 items-center"
									>
										{speeds.map((speed) => {
											const isCurrent = speed === mediaPlaybackRate;
											return (
												<motion.button
													key={speed}
													type="button"
													aria-pressed={isCurrent}
													aria-label={`${speed}× speed`}
													onClick={() => {
														onSelectSpeed(speed);
														collapse();
													}}
													onHoverStart={() => setPreviewSpeed(speed)}
													onHoverEnd={() => setPreviewSpeed(null)}
													onFocus={() => setPreviewSpeed(speed)}
													whileTap={{ scale: 0.96 }}
													transition={{ duration: 0.1 }}
													className={`hit focus-ring inline-flex justify-center items-center px-1.5 sm:px-2 min-w-8 sm:min-w-10 min-h-8 font-medium tabular-nums rounded-md transition-colors duration-150 text-caption sm:text-ui ${
														isCurrent
															? "text-white bg-white/15"
															: "text-white/60 hover:text-white"
													}`}
												>
													{speed}×
												</motion.button>
											);
										})}
									</motion.div>
								) : (
									<motion.button
										key="current"
										ref={collapsedRef}
										type="button"
										layout="position"
										initial={{ opacity: 0 }}
										animate={{ opacity: 1 }}
										exit={{ opacity: 0 }}
										transition={{ duration: 0.13, ease: "easeOut" }}
										whileTap={{ scale: 0.96 }}
										onClick={() => setPinned(true)}
										aria-label={`Playback speed, ${mediaPlaybackRate}×`}
										className="flex gap-1.5 items-center px-2 min-h-8 rounded-md hit focus-ring sm:gap-2 max-sm:min-h-10 max-sm:px-3"
									>
										<GaugeIcon
											aria-hidden="true"
											strokeWidth={1.5}
											className="size-3.5 sm:size-4 text-white/80"
										/>
										<span className="font-medium tabular-nums text-caption sm:text-ui">
											{mediaPlaybackRate}×
										</span>
									</motion.button>
								)}
							</AnimatePresence>
						</div>
						{effectiveDuration > 0 && (
							<motion.div
								layout="position"
								className="flex gap-1 sm:gap-1.5 justify-center items-center px-2 sm:px-3 py-0.5 sm:py-1 text-micro sm:text-caption rounded-lg sm:rounded-xl tabular-nums bg-black/40 max-[359px]:hidden"
							>
								{showSavings ? (
									<>
										<span className="line-through text-white/50">
											{formatPlaybackDuration(effectiveDuration)}
										</span>
										<ZapIcon
											aria-hidden="true"
											className="text-yellow-400 size-2.5 sm:size-3"
											fill="currentColor"
										/>
										<span className="font-medium text-white">
											{formatPlaybackDuration(acceleratedDuration)}
										</span>
									</>
								) : (
									<span className="font-medium text-white/80">
										{formatPlaybackDuration(acceleratedDuration)}
									</span>
								)}
							</motion.div>
						)}
					</motion.div>
				</motion.div>
			)}
		</AnimatePresence>
	);

	if (layout === "inline") return dial;

	// Anchored to the ring's bottom edge (the ring is size-14 / xs:size-16 /
	// md:size-20 and centred in the frame) plus an 8px gap, so it follows the
	// ring instead of a fixed offset.
	return (
		<div className="absolute inset-0 z-20 pointer-events-none">
			<div className="flex absolute left-0 right-0 justify-center top-[calc(50%+36px)] xs:top-[calc(50%+40px)] md:top-[calc(50%+48px)]">
				{dial}
			</div>
		</div>
	);
}

interface MediaPlayerLoopProps extends React.ComponentProps<typeof Button> {}

function MediaPlayerLoop(props: MediaPlayerLoopProps) {
	const { children, className, disabled, ...loopProps } = props;

	const context = useMediaPlayerContext("MediaPlayerLoop");
	const isDisabled = disabled || context.disabled;

	const [isLooping, setIsLooping] = React.useState(() => {
		const mediaElement = context.mediaRef.current;
		return mediaElement?.loop ?? false;
	});

	React.useEffect(() => {
		const mediaElement = context.mediaRef.current;
		if (!mediaElement) return;

		setIsLooping(mediaElement.loop);

		const checkLoop = () => setIsLooping(mediaElement.loop);
		const observer = new MutationObserver(checkLoop);
		observer.observe(mediaElement, {
			attributes: true,
			attributeFilter: ["loop"],
		});

		return () => observer.disconnect();
	}, [context.mediaRef]);

	const onLoopToggle = React.useCallback(
		(event: React.MouseEvent<HTMLButtonElement>) => {
			props.onClick?.(event);
			if (event.defaultPrevented) return;

			const mediaElement = context.mediaRef.current;
			if (mediaElement) {
				const newLoopState = !mediaElement.loop;
				mediaElement.loop = newLoopState;
				setIsLooping(newLoopState);
			}
		},
		[context.mediaRef, props.onClick],
	);

	return (
		<MediaPlayerTooltip
			tooltip={isLooping ? "Disable loop" : "Enable loop"}
			shortcut="R"
		>
			<PlayerButton
				type="button"
				aria-controls={context.mediaId}
				aria-label={isLooping ? "Disable loop" : "Enable loop"}
				data-disabled={isDisabled ? "" : undefined}
				data-slot="media-player-loop"
				data-state={isLooping ? "on" : "off"}
				disabled={isDisabled}
				{...loopProps}
				variant="ghost"
				size="icon"
				className={cn("size-8", className)}
				onClick={onLoopToggle}
			>
				{children ??
					(isLooping ? (
						<RepeatIcon className="text-muted-foreground" />
					) : (
						<RepeatIcon />
					))}
			</PlayerButton>
		</MediaPlayerTooltip>
	);
}

interface MediaPlayerFullscreenProps
	extends React.ComponentProps<typeof Button> {}

function MediaPlayerFullscreen(props: MediaPlayerFullscreenProps) {
	const { children, className, disabled, ...fullscreenProps } = props;

	const context = useMediaPlayerContext("MediaPlayerFullscreen");
	const dispatch = useMediaDispatch();
	const isFullscreen = useMediaSelector(selectFullscreen);

	const isDisabled = disabled || context.disabled;

	const onFullscreen = React.useCallback(
		(event: React.MouseEvent<HTMLButtonElement>) => {
			props.onClick?.(event);

			if (event.defaultPrevented) return;

			dispatch({
				type: isFullscreen
					? MediaActionTypes.MEDIA_EXIT_FULLSCREEN_REQUEST
					: MediaActionTypes.MEDIA_ENTER_FULLSCREEN_REQUEST,
			});
		},
		[dispatch, props.onClick, isFullscreen],
	);

	return (
		<MediaPlayerTooltip
			tooltip={isFullscreen ? "Exit fullscreen" : "Fullscreen"}
			shortcut="F"
		>
			<PlayerButton
				type="button"
				aria-label={isFullscreen ? "Exit fullscreen" : "Fullscreen"}
				data-disabled={isDisabled ? "" : undefined}
				data-slot="media-player-fullscreen"
				data-state={isFullscreen ? "on" : "off"}
				disabled={isDisabled}
				{...fullscreenProps}
				variant="ghost"
				size="icon"
				className={cn("size-8", className)}
				onClick={onFullscreen}
			>
				{children ?? (isFullscreen ? <Minimize2Icon /> : <Maximize2Icon />)}
			</PlayerButton>
		</MediaPlayerTooltip>
	);
}

interface MediaPlayerPiPProps extends React.ComponentProps<typeof Button> {
	onPipError?: (error: unknown, state: "enter" | "exit") => void;
}

function MediaPlayerPiP(props: MediaPlayerPiPProps) {
	const { children, className, onPipError, disabled, ...pipButtonProps } =
		props;

	const context = useMediaPlayerContext("MediaPlayerPiP");
	const dispatch = useMediaDispatch();
	const isPictureInPicture = useMediaSelector(selectPip);

	const isDisabled = disabled || context.disabled;

	const onPictureInPicture = React.useCallback(
		(event: React.MouseEvent<HTMLButtonElement>) => {
			props.onClick?.(event);

			if (event.defaultPrevented) return;

			dispatch({
				type: isPictureInPicture
					? MediaActionTypes.MEDIA_EXIT_PIP_REQUEST
					: MediaActionTypes.MEDIA_ENTER_PIP_REQUEST,
			});

			const mediaElement = context.mediaRef.current;

			if (mediaElement instanceof HTMLVideoElement) {
				if (isPictureInPicture) {
					document.exitPictureInPicture().catch((error) => {
						onPipError?.(error, "exit");
					});
				} else {
					mediaElement.requestPictureInPicture().catch((error) => {
						onPipError?.(error, "enter");
					});
				}
			}
		},
		[dispatch, props.onClick, isPictureInPicture, onPipError, context.mediaRef],
	);

	return (
		<MediaPlayerTooltip
			tooltip={
				isPictureInPicture ? "Exit picture in picture" : "Picture in picture"
			}
			shortcut="P"
		>
			<PlayerButton
				type="button"
				aria-controls={context.mediaId}
				aria-label={
					isPictureInPicture ? "Exit picture in picture" : "Picture in picture"
				}
				data-disabled={isDisabled ? "" : undefined}
				data-slot="media-player-pip"
				data-state={isPictureInPicture ? "on" : "off"}
				disabled={isDisabled}
				{...pipButtonProps}
				variant="ghost"
				size="icon"
				className={cn("size-8", className)}
				onClick={onPictureInPicture}
			>
				{isPictureInPicture ? (
					<PictureInPicture2Icon />
				) : (
					<PictureInPictureIcon />
				)}
			</PlayerButton>
		</MediaPlayerTooltip>
	);
}

interface MediaPlayerCaptionsProps extends React.ComponentProps<typeof Button> {
	setToggleCaptions?: (toggleCaptions: boolean) => void;
	toggleCaptions?: boolean;
}

function MediaPlayerCaptions(props: MediaPlayerCaptionsProps) {
	const {
		children,
		className,
		disabled,
		toggleCaptions,
		setToggleCaptions,
		...captionsProps
	} = props;

	const context = useMediaPlayerContext("MediaPlayerCaptions");

	const isDisabled = disabled || context.disabled;
	const onCaptionsToggle = React.useCallback(() => {
		setToggleCaptions?.(!toggleCaptions);
	}, [toggleCaptions, setToggleCaptions]);

	return (
		<MediaPlayerTooltip
			tooltip={toggleCaptions ? "Turn off captions" : "Turn on captions"}
		>
			<PlayerButton
				type="button"
				aria-controls={context.mediaId}
				aria-label={toggleCaptions ? "Turn off captions" : "Turn on captions"}
				data-disabled={isDisabled ? "" : undefined}
				data-slot="media-player-captions"
				data-state={toggleCaptions ? "on" : "off"}
				disabled={isDisabled}
				{...captionsProps}
				variant="ghost"
				size="icon"
				className={cn("size-8", className)}
				onClick={onCaptionsToggle}
			>
				{children ?? (toggleCaptions ? <SubtitlesIcon /> : <CaptionsOffIcon />)}
			</PlayerButton>
		</MediaPlayerTooltip>
	);
}

type EnhancedAudioStatus = "PROCESSING" | "COMPLETE" | "ERROR" | "SKIPPED";

interface MediaPlayerEnhancedAudioProps
	extends React.ComponentProps<typeof Button> {
	enhancedAudioStatus?: EnhancedAudioStatus | null;
	enhancedAudioEnabled?: boolean;
	setEnhancedAudioEnabled?: (enabled: boolean) => void;
}

function MediaPlayerEnhancedAudio(props: MediaPlayerEnhancedAudioProps) {
	const {
		children,
		className,
		disabled,
		enhancedAudioStatus,
		enhancedAudioEnabled,
		setEnhancedAudioEnabled,
		...enhancedAudioProps
	} = props;

	const context = useMediaPlayerContext("MediaPlayerEnhancedAudio");

	const isProcessing = enhancedAudioStatus === "PROCESSING";
	const isComplete = enhancedAudioStatus === "COMPLETE";
	const isDisabled = disabled || context.disabled || !isComplete;

	const onEnhancedAudioToggle = React.useCallback(() => {
		if (isComplete) {
			setEnhancedAudioEnabled?.(!enhancedAudioEnabled);
		}
	}, [enhancedAudioEnabled, setEnhancedAudioEnabled, isComplete]);

	if (
		!enhancedAudioStatus ||
		enhancedAudioStatus === "ERROR" ||
		enhancedAudioStatus === "SKIPPED"
	) {
		return null;
	}

	const tooltipText = isProcessing
		? "Enhancing audio..."
		: enhancedAudioEnabled
			? "Enhanced audio on"
			: "Enhance audio";

	return (
		<MediaPlayerTooltip tooltip={tooltipText}>
			<PlayerButton
				type="button"
				aria-controls={context.mediaId}
				aria-label={
					isProcessing
						? "Audio enhancement in progress"
						: enhancedAudioEnabled
							? "Disable enhanced audio"
							: "Enable enhanced audio"
				}
				data-disabled={isDisabled ? "" : undefined}
				data-slot="media-player-enhanced-audio"
				data-state={enhancedAudioEnabled ? "on" : "off"}
				disabled={isDisabled}
				{...enhancedAudioProps}
				variant="ghost"
				size="icon"
				className={cn(
					"size-8",
					enhancedAudioEnabled && "text-blue-500",
					className,
				)}
				onClick={onEnhancedAudioToggle}
			>
				{children ??
					(isProcessing ? (
						<Loader2Icon className="animate-spin" />
					) : (
						<AudioLinesIcon className="size-4" strokeWidth={1.5} />
					))}
			</PlayerButton>
		</MediaPlayerTooltip>
	);
}

interface EnhancedAudioSyncProps {
	enhancedAudioRef: React.RefObject<HTMLAudioElement | null>;
	videoRef: React.RefObject<HTMLVideoElement | null>;
	enhancedAudioEnabled: boolean;
	enhancedAudioMuted: boolean;
}

function EnhancedAudioSync({
	enhancedAudioRef,
	videoRef,
	enhancedAudioEnabled,
	enhancedAudioMuted,
}: EnhancedAudioSyncProps) {
	const mediaVolume = useMediaSelector(selectVolume);
	const wasEnhancedRef = React.useRef(false);

	const syncEnhancedAudio = React.useCallback(() => {
		const video = videoRef.current;
		const audio = enhancedAudioRef.current;
		if (!video || !audio) return;
		audio.currentTime = video.currentTime;
		audio.playbackRate = video.playbackRate;
	}, [enhancedAudioRef, videoRef]);

	React.useEffect(() => {
		const video = videoRef.current;
		const audio = enhancedAudioRef.current;
		if (!video || !audio) return;

		const handlePlay = () => {
			if (!enhancedAudioEnabled) return;
			syncEnhancedAudio();
			if (audio.muted) {
				audio.pause();
				return;
			}
			audio.play().catch(() => {});
		};

		const handlePause = () => {
			audio.pause();
		};

		const handleSeeked = () => {
			if (enhancedAudioEnabled) {
				syncEnhancedAudio();
			}
		};

		const handleRateChange = () => {
			if (enhancedAudioEnabled) {
				audio.playbackRate = video.playbackRate;
			}
		};

		video.addEventListener("play", handlePlay);
		video.addEventListener("pause", handlePause);
		video.addEventListener("seeked", handleSeeked);
		video.addEventListener("ratechange", handleRateChange);

		return () => {
			video.removeEventListener("play", handlePlay);
			video.removeEventListener("pause", handlePause);
			video.removeEventListener("seeked", handleSeeked);
			video.removeEventListener("ratechange", handleRateChange);
		};
	}, [enhancedAudioEnabled, syncEnhancedAudio, videoRef, enhancedAudioRef]);

	React.useEffect(() => {
		const video = videoRef.current;
		const audio = enhancedAudioRef.current;
		if (!video || !audio) return;

		const wasEnhanced = wasEnhancedRef.current;

		if (enhancedAudioEnabled) {
			wasEnhancedRef.current = true;

			video.muted = true;
			audio.volume = mediaVolume;
			audio.muted = enhancedAudioMuted;
			syncEnhancedAudio();

			if (!video.paused) {
				if (enhancedAudioMuted) {
					audio.pause();
				} else {
					audio.play().catch(() => {});
				}
			}

			return;
		}

		wasEnhancedRef.current = false;

		audio.pause();

		if (wasEnhanced) {
			video.muted = enhancedAudioMuted;
		}
	}, [
		enhancedAudioEnabled,
		enhancedAudioMuted,
		mediaVolume,
		syncEnhancedAudio,
		videoRef,
		enhancedAudioRef,
	]);

	return null;
}

interface MediaPlayerDownloadProps
	extends React.ComponentProps<typeof Button> {}

function MediaPlayerDownload(props: MediaPlayerDownloadProps) {
	const { children, className, disabled, ...downloadProps } = props;

	const context = useMediaPlayerContext("MediaPlayerDownload");

	const isDisabled = disabled || context.disabled;

	const onDownload = React.useCallback(
		(event: React.MouseEvent<HTMLButtonElement>) => {
			props.onClick?.(event);

			if (event.defaultPrevented) return;

			const mediaElement = context.mediaRef.current;

			if (!mediaElement || !mediaElement.currentSrc) return;

			const link = document.createElement("a");
			link.href = mediaElement.currentSrc;
			link.download = "";
			document.body.appendChild(link);
			link.click();
			document.body.removeChild(link);
		},
		[context.mediaRef, props.onClick],
	);

	return (
		<MediaPlayerTooltip tooltip="Download" shortcut="D">
			<PlayerButton
				type="button"
				aria-controls={context.mediaId}
				aria-label="Download"
				data-disabled={isDisabled ? "" : undefined}
				data-slot="media-player-download"
				disabled={isDisabled}
				{...downloadProps}
				variant="ghost"
				size="icon"
				className={cn("size-8", className)}
				onClick={onDownload}
			>
				{children ?? <DownloadIcon />}
			</PlayerButton>
		</MediaPlayerTooltip>
	);
}

type CaptionLanguage = string;

interface CaptionOption {
	code: CaptionLanguage;
	name: string;
}

interface MediaPlayerSettingsProps extends MediaPlayerPlaybackSpeedProps {
	enhancedAudioStatus?: EnhancedAudioStatus | null;
	enhancedAudioEnabled?: boolean;
	setEnhancedAudioEnabled?: (enabled: boolean) => void;
	captionLanguage?: CaptionLanguage;
	onCaptionLanguageChange?: (language: CaptionLanguage) => void;
	availableCaptions?: CaptionOption[];
	isCaptionLoading?: boolean;
	hasCaptions?: boolean;
}

function MediaPlayerSettings(props: MediaPlayerSettingsProps) {
	const {
		open,
		defaultOpen,
		onOpenChange: onOpenChangeProp,
		sideOffset = FLOATING_MENU_SIDE_OFFSET,
		speeds = SPEEDS,
		asChild,
		modal = false,
		className,
		disabled,
		enhancedAudioStatus,
		enhancedAudioEnabled,
		setEnhancedAudioEnabled,
		captionLanguage = "original",
		onCaptionLanguageChange,
		availableCaptions = [],
		isCaptionLoading = false,
		hasCaptions = false,
		...settingsProps
	} = props;

	const context = useMediaPlayerContext(SETTINGS_NAME);
	const store = useStoreContext(SETTINGS_NAME);
	const dispatch = useMediaDispatch();

	const mediaPlaybackRate = useMediaSelector(selectPlaybackRate);
	const mediaSubtitlesList = useMediaSelector(selectSubtitlesList);
	const mediaSubtitlesShowing = useMediaSelector(selectSubtitlesShowing);
	const mediaRenditionList = useMediaSelector(selectRenditionList);
	const selectedRenditionId = useMediaSelector(selectRenditionSelected);

	const isDisabled = disabled || context.disabled;
	const isSubtitlesActive = mediaSubtitlesShowing.length > 0;

	const onPlaybackRateChange = React.useCallback(
		(rate: number) => {
			dispatch({
				type: MediaActionTypes.MEDIA_PLAYBACK_RATE_REQUEST,
				detail: rate,
			});
		},
		[dispatch],
	);

	const onRenditionChange = React.useCallback(
		(renditionId: string) => {
			dispatch({
				type: MediaActionTypes.MEDIA_RENDITION_REQUEST,
				detail: renditionId === "auto" ? undefined : renditionId,
			});
		},
		[dispatch],
	);

	const _onSubtitlesToggle = React.useCallback(() => {
		dispatch({
			type: MediaActionTypes.MEDIA_TOGGLE_SUBTITLES_REQUEST,
			detail: false,
		});
	}, [dispatch]);

	const _onShowSubtitleTrack = React.useCallback(
		(subtitleTrack: (typeof mediaSubtitlesList)[number]) => {
			dispatch({
				type: MediaActionTypes.MEDIA_TOGGLE_SUBTITLES_REQUEST,
				detail: false,
			});
			dispatch({
				type: MediaActionTypes.MEDIA_SHOW_SUBTITLES_REQUEST,
				detail: subtitleTrack,
			});
		},
		[dispatch],
	);

	const _selectedSubtitleLabel = React.useMemo(() => {
		if (!isSubtitlesActive) return "Off";
		if (mediaSubtitlesShowing.length > 0) {
			return mediaSubtitlesShowing[0]?.label ?? "On";
		}
		return "Off";
	}, [isSubtitlesActive, mediaSubtitlesShowing]);

	const selectedRenditionLabel = React.useMemo(() => {
		if (!selectedRenditionId) return "Auto";

		const currentRendition = mediaRenditionList?.find(
			(rendition) => rendition.id === selectedRenditionId,
		);
		if (!currentRendition) return "Auto";

		if (currentRendition.height) return `${currentRendition.height}p`;
		if (currentRendition.width) return `${currentRendition.width}p`;
		return currentRendition.id ?? "Auto";
	}, [selectedRenditionId, mediaRenditionList]);

	const onOpenChange = React.useCallback(
		(open: boolean) => {
			store.setState("menuOpen", open);
			onOpenChangeProp?.(open);
		},
		[store.setState, onOpenChangeProp],
	);

	return (
		<DropdownMenu
			modal={modal}
			open={open}
			defaultOpen={defaultOpen}
			onOpenChange={onOpenChange}
		>
			<MediaPlayerTooltip tooltip="Settings">
				<DropdownMenuTrigger asChild>
					<PlayerButton
						type="button"
						aria-controls={context.mediaId}
						aria-label="Settings"
						data-disabled={isDisabled ? "" : undefined}
						data-slot="media-player-settings"
						disabled={isDisabled}
						{...settingsProps}
						variant="ghost"
						size="icon"
						className={cn(
							"size-8 aria-[expanded=true]:bg-gray-12/20",
							className,
						)}
					>
						<SettingsIcon />
					</PlayerButton>
				</DropdownMenuTrigger>
			</MediaPlayerTooltip>
			<DropdownMenuContent
				align="end"
				side="top"
				sideOffset={sideOffset}
				container={context.portalContainer}
				className="w-56 data-[side=top]:mb-3.5"
			>
				<DropdownMenuLabel className="sr-only">Settings</DropdownMenuLabel>
				<DropdownMenuSub>
					<DropdownMenuSubTrigger>
						<span className="flex-1">Speed</span>
						<span className="ml-auto text-caption text-gray-11 tabular-nums">
							{mediaPlaybackRate}×
						</span>
					</DropdownMenuSubTrigger>
					<DropdownMenuSubContent>
						{speeds.map((speed) => (
							<DropdownMenuItem
								key={speed}
								className="justify-between"
								onSelect={() => onPlaybackRateChange(speed)}
							>
								{speed}×{mediaPlaybackRate === speed && <CheckIcon />}
							</DropdownMenuItem>
						))}
					</DropdownMenuSubContent>
				</DropdownMenuSub>
				{enhancedAudioStatus === "COMPLETE" && (
					<DropdownMenuItem
						className="justify-between"
						onSelect={() => setEnhancedAudioEnabled?.(!enhancedAudioEnabled)}
					>
						<span className="flex items-center gap-2">
							<AudioLinesIcon className="size-4" strokeWidth={1.5} />
							Enhanced Audio
						</span>
						{enhancedAudioEnabled && <CheckIcon />}
					</DropdownMenuItem>
				)}
				{context.isVideo && mediaRenditionList.length > 0 && (
					<DropdownMenuSub>
						<DropdownMenuSubTrigger>
							<span className="flex-1">Quality</span>
							<span className="ml-auto text-caption text-gray-11 tabular-nums">
								{selectedRenditionLabel}
							</span>
						</DropdownMenuSubTrigger>
						<DropdownMenuSubContent>
							<DropdownMenuItem
								className="justify-between"
								onSelect={() => onRenditionChange("auto")}
							>
								Auto
								{!selectedRenditionId && <CheckIcon />}
							</DropdownMenuItem>
							{mediaRenditionList
								.slice()
								.sort((a, b) => {
									const aHeight = a.height ?? 0;
									const bHeight = b.height ?? 0;
									return bHeight - aHeight;
								})
								.map((rendition) => {
									const label = rendition.height
										? `${rendition.height}p`
										: rendition.width
											? `${rendition.width}p`
											: (rendition.id ?? "Unknown");

									const selected = rendition.id === selectedRenditionId;

									return (
										<DropdownMenuItem
											key={rendition.id}
											className="justify-between"
											onSelect={() => onRenditionChange(rendition.id ?? "")}
										>
											{label}
											{selected && <CheckIcon />}
										</DropdownMenuItem>
									);
								})}
						</DropdownMenuSubContent>
					</DropdownMenuSub>
				)}
				{hasCaptions && (
					<DropdownMenuSub>
						<DropdownMenuSubTrigger disabled={isCaptionLoading}>
							<span className="flex items-center gap-2 flex-1">
								<GlobeIcon className="size-4" />
								Captions
							</span>
							<span className="ml-auto text-caption text-gray-11 tabular-nums">
								{isCaptionLoading
									? "..."
									: captionLanguage === "off"
										? "Off"
										: captionLanguage === "original"
											? "Original"
											: (availableCaptions.find(
													(c) => c.code === captionLanguage,
												)?.name ?? captionLanguage)}
							</span>
						</DropdownMenuSubTrigger>
						<DropdownMenuSubContent className="max-h-64 overflow-y-auto">
							<DropdownMenuItem
								className="justify-between"
								onSelect={() => onCaptionLanguageChange?.("off")}
							>
								Off
								{captionLanguage === "off" && <CheckIcon />}
							</DropdownMenuItem>
							<DropdownMenuItem
								className="justify-between"
								onSelect={() => onCaptionLanguageChange?.("original")}
							>
								Original
								{captionLanguage === "original" && <CheckIcon />}
							</DropdownMenuItem>
							{availableCaptions.map((caption) => (
								<DropdownMenuItem
									key={caption.code}
									className="justify-between"
									onSelect={() => onCaptionLanguageChange?.(caption.code)}
								>
									{caption.name}
									{captionLanguage === caption.code && <CheckIcon />}
								</DropdownMenuItem>
							))}
						</DropdownMenuSubContent>
					</DropdownMenuSub>
				)}
			</DropdownMenuContent>
		</DropdownMenu>
	);
}

interface MediaPlayerPortalProps {
	container?: Element | DocumentFragment | null;
	children?: React.ReactNode;
}

function MediaPlayerPortal(props: MediaPlayerPortalProps) {
	const { container: containerProp, children } = props;

	const context = useMediaPlayerContext("MediaPlayerPortal");
	const container = containerProp ?? context.portalContainer;

	if (!container) return null;

	return ReactDOM.createPortal(children, container);
}

interface MediaPlayerTooltipProps
	extends React.ComponentProps<typeof Tooltip>,
		Pick<React.ComponentProps<typeof TooltipContent>, "sideOffset"> {
	tooltip?: string;
	shortcut?: string | string[];
}

function MediaPlayerTooltip(props: MediaPlayerTooltipProps) {
	const {
		tooltip,
		shortcut,
		delayDuration,
		sideOffset,
		children,
		...tooltipProps
	} = props;

	const context = useMediaPlayerContext("MediaPlayerTooltip");
	const tooltipDelayDuration = delayDuration ?? context.tooltipDelayDuration;
	const tooltipSideOffset = sideOffset ?? CONTROL_TOOLTIP_SIDE_OFFSET;

	if ((!tooltip && !shortcut) || context.withoutTooltip) return <>{children}</>;

	const shortcutKeys = Array.isArray(shortcut)
		? shortcut
		: shortcut
			? [shortcut]
			: [];

	return (
		<Tooltip {...tooltipProps} delayDuration={tooltipDelayDuration}>
			<TooltipTrigger
				className="text-foreground focus-visible:ring-ring/50"
				asChild
			>
				{children}
			</TooltipTrigger>
			<TooltipContent
				container={context.portalContainer}
				sideOffset={tooltipSideOffset}
				className="flex items-center gap-2 rounded-md bg-gray-1 px-2 py-1 font-medium text-xs text-gray-12 shadow-app-pop [&>span]:hidden"
			>
				<p>{tooltip}</p>
				{shortcutKeys.length > 0 && (
					<div className="flex gap-1 items-center">
						{shortcutKeys.map((shortcutKey) => (
							<kbd
								key={shortcutKey}
								className="px-1 font-sans font-medium rounded border select-none border-gray-5 text-micro text-gray-11"
							>
								{shortcutKey}
							</kbd>
						))}
					</div>
				)}
			</TooltipContent>
		</Tooltip>
	);
}

export {
	MediaPlayerRoot as MediaPlayer,
	MediaPlayerVideo,
	MediaPlayerAudio,
	MediaPlayerControls,
	MediaPlayerControlsOverlay,
	MediaPlayerLoading,
	MediaPlayerError,
	MediaPlayerVolumeIndicator,
	MediaPlayerPlay,
	MediaPlayerSeekBackward,
	MediaPlayerSeekForward,
	MediaPlayerSeek,
	MediaPlayerVolume,
	MediaPlayerTime,
	MediaPlayerPlaybackSpeed,
	MediaPlayerPlaybackSpeedDial,
	MediaPlayerLoop,
	MediaPlayerFullscreen,
	MediaPlayerPiP,
	MediaPlayerCaptions,
	MediaPlayerEnhancedAudio,
	MediaPlayerDownload,
	MediaPlayerSettings,
	MediaPlayerPortal,
	MediaPlayerTooltip,
	EnhancedAudioSync,
	MediaPlayerRoot as Root,
	MediaPlayerVideo as Video,
	MediaPlayerAudio as Audio,
	MediaPlayerControls as Controls,
	MediaPlayerControlsOverlay as ControlsOverlay,
	MediaPlayerLoading as Loading,
	MediaPlayerVolumeIndicator as VolumeIndicator,
	MediaPlayerError as Error,
	MediaPlayerPlay as Play,
	MediaPlayerSeekBackward as SeekBackward,
	MediaPlayerSeekForward as SeekForward,
	MediaPlayerSeek as Seek,
	MediaPlayerVolume as Volume,
	MediaPlayerTime as Time,
	MediaPlayerPlaybackSpeed as PlaybackSpeed,
	MediaPlayerLoop as Loop,
	MediaPlayerFullscreen as Fullscreen,
	MediaPlayerPiP as PiP,
	MediaPlayerCaptions as Captions,
	MediaPlayerEnhancedAudio as EnhancedAudio,
	MediaPlayerDownload as Download,
	MediaPlayerSettings as Settings,
	MediaPlayerPortal as Portal,
	MediaPlayerTooltip as Tooltip,
	useMediaSelector as useMediaPlayer,
	useStoreSelector as useMediaPlayerStore,
};

export type { CaptionOption, CaptionLanguage };
