import {
	AUTO_LEVEL,
	type CapPlayerLevel,
} from "@/components/cap-player/source";

export const SHARE_BACK_BUFFER_SECONDS = 30;
export const BASE_FORWARD_BUFFER_SECONDS = 30;
export const BASE_MAX_BUFFER_SECONDS = 60;
export const BASE_MAX_BUFFER_BYTES = 60_000_000;
export const BASE_BANDWIDTH_FACTOR = 0.8;
export const BASE_BANDWIDTH_UP_FACTOR = 0.65;
export const STALL_DOWNSHIFT_BUFFER_SECONDS = 1.5;

export function normalizedPlaybackRate(playbackRate: number): number {
	return Number.isFinite(playbackRate) && playbackRate > 1 ? playbackRate : 1;
}

export function rateAdjustedHlsConfig(playbackRate: number) {
	const rate = normalizedPlaybackRate(playbackRate);
	return {
		abrBandWidthFactor: Math.min(0.85, BASE_BANDWIDTH_FACTOR / rate),
		abrBandWidthUpFactor: Math.min(0.7, BASE_BANDWIDTH_UP_FACTOR / rate),
		maxBufferLength: Math.round(BASE_FORWARD_BUFFER_SECONDS * rate),
		maxMaxBufferLength: Math.round(BASE_MAX_BUFFER_SECONDS * rate),
		maxBufferSize: Math.round(BASE_MAX_BUFFER_BYTES * Math.min(rate, 2)),
		maxStarvationDelay: 2,
		maxLoadingDelay: 2,
	};
}

type MediaSourceFactory = typeof MediaSource;
type MseWindow = Window &
	typeof globalThis & {
		ManagedMediaSource?: MediaSourceFactory;
		WebKitMediaSource?: MediaSourceFactory;
	};

export function canUseMse(): boolean {
	if (typeof window === "undefined") return false;
	const mediaSource =
		(window as MseWindow).ManagedMediaSource ??
		window.MediaSource ??
		(window as MseWindow).WebKitMediaSource;
	return typeof mediaSource?.isTypeSupported === "function";
}

// Early playback needs the classic MediaSource: on ManagedMediaSource alone
// (iPhone) the final segment of a growing playlist went missing.
export function canUseClassicMse(): boolean {
	return (
		typeof window !== "undefined" &&
		typeof window.MediaSource?.isTypeSupported === "function"
	);
}

export function playerSize(video: HTMLVideoElement) {
	const scale = window.devicePixelRatio || 1;
	return {
		width: video.clientWidth * scale,
		height: video.clientHeight * scale,
	};
}

export function stallRecoveryAction({
	levelCount,
	autoLevelEnabled,
	currentLevel,
	forwardBuffer,
	playbackRate,
}: {
	levelCount: number;
	autoLevelEnabled: boolean;
	currentLevel: number;
	forwardBuffer: number;
	playbackRate: number;
}): "next" | "immediate" | null {
	if (levelCount <= 1 || !autoLevelEnabled || currentLevel <= 0) return null;
	const urgentBuffer =
		STALL_DOWNSHIFT_BUFFER_SECONDS * normalizedPlaybackRate(playbackRate);
	return forwardBuffer < urgentBuffer ? "immediate" : "next";
}

export type HlsQualitySelection = number | "auto";

export type HlsQualityLevel = {
	id: number;
	label: string;
	width: number;
	height: number;
	bitrate: number;
	active: boolean;
};

/**
 * Field names match `MediaPlayerSettings`'s quality props, so the object can
 * be spread straight onto the settings menu.
 */
export type HlsQuality = {
	qualityLevels: readonly HlsQualityLevel[];
	currentQualityLevel: HlsQualitySelection;
	onQualityLevelChange: (qualityLevel: HlsQualitySelection) => void;
};

export function toHlsLevel(selection: HlsQualitySelection): number {
	return selection === "auto" ? AUTO_LEVEL : selection;
}

// `listLevels` keeps one level per label, so the playing level is matched by
// label: a rung hls.js lists twice still shows as the one being played.
export function qualityLevelsFor(
	levels: readonly CapPlayerLevel[],
	playingLabel: string | null,
): HlsQualityLevel[] {
	return levels.map((level) => ({
		id: level.index,
		label: level.label,
		width: level.width,
		height: level.height,
		bitrate: level.bitrate,
		active: level.label === playingLabel,
	}));
}
