import { captureVideoFrameDataUrl } from "./video-frame-thumbnail";

/**
 * The hover preview of the seek bar asks for the frame at the time under the
 * pointer, which is rarely where the video is: the player's own element shows
 * the frame playback reached, so capturing it gave the tooltip that frame
 * instead (#2936). The preview seeks a second video of the same source and
 * leaves the player's element where it is.
 */

/** Hover times within this many seconds share one capture. */
export const HOVER_PREVIEW_BUCKET_SECONDS = 0.5;

const MAX_CACHED_FRAMES = 64;

export interface HoverFramePreviewOptions {
	/** The source to capture from, read when the first frame is asked for. */
	source: () => string | null | undefined;
	/** Called once a frame the pointer asked for is ready to be read again. */
	onReady?: () => void;
	createVideo?: () => HTMLVideoElement;
	capture?: (video: HTMLVideoElement) => string | undefined;
	metadataTimeoutMs?: number;
	seekTimeoutMs?: number;
}

export interface HoverFramePreview {
	/** The frame at [time], when it has already been captured. */
	frameAt(time: number): string | undefined;
	dispose(): void;
}

const bucketOf = (time: number) =>
	Math.round(time / HOVER_PREVIEW_BUCKET_SECONDS);

export function createHoverFramePreview(
	options: HoverFramePreviewOptions,
): HoverFramePreview {
	const createVideo =
		options.createVideo ?? (() => document.createElement("video"));
	const capture =
		options.capture ??
		((video: HTMLVideoElement) => captureVideoFrameDataUrl({ video }));
	const metadataTimeoutMs = options.metadataTimeoutMs ?? 8000;
	const seekTimeoutMs = options.seekTimeoutMs ?? 4000;

	const frames = new Map<number, string>();
	let video: HTMLVideoElement | null = null;
	let pending: number | null = null;
	let running = false;
	let disposed = false;

	const remember = (bucket: number, url: string) => {
		if (frames.size >= MAX_CACHED_FRAMES) {
			const oldest = frames.keys().next();
			if (!oldest.done) frames.delete(oldest.value);
		}
		frames.set(bucket, url);
	};

	const ensureVideo = () => {
		if (video) return video;
		const source = options.source();
		if (!source) return null;
		const element = createVideo();
		element.muted = true;
		element.playsInline = true;
		element.preload = "auto";
		element.src = source;
		video = element;
		return element;
	};

	const waitForMetadata = (element: HTMLVideoElement) => {
		if (element.readyState >= 1) return Promise.resolve(true);
		return new Promise<boolean>((resolve) => {
			const settle = (value: boolean) => {
				clearTimeout(timer);
				element.removeEventListener("loadedmetadata", loaded);
				element.removeEventListener("error", failed);
				resolve(value);
			};
			const loaded = () => settle(true);
			const failed = () => settle(false);
			const timer = setTimeout(() => settle(false), metadataTimeoutMs);
			element.addEventListener("loadedmetadata", loaded);
			element.addEventListener("error", failed);
		});
	};

	const seek = (element: HTMLVideoElement, time: number) =>
		new Promise<boolean>((resolve) => {
			const settle = (value: boolean) => {
				clearTimeout(timer);
				element.removeEventListener("seeked", seeked);
				element.removeEventListener("error", failed);
				resolve(value);
			};
			const seeked = () => settle(true);
			const failed = () => settle(false);
			const timer = setTimeout(() => settle(false), seekTimeoutMs);
			element.addEventListener("seeked", seeked);
			element.addEventListener("error", failed);
			try {
				element.currentTime = time;
			} catch {
				settle(false);
			}
		});

	const run = async () => {
		if (running) return;
		running = true;
		try {
			while (pending !== null && !disposed) {
				const bucket = pending;
				pending = null;
				const element = ensureVideo();
				if (!element) break;
				if (!(await waitForMetadata(element)) || disposed) continue;
				const time = bucket * HOVER_PREVIEW_BUCKET_SECONDS;
				if (!(await seek(element, time)) || disposed) continue;
				const url = capture(element);
				if (!url) continue;
				remember(bucket, url);
				if (pending === null) options.onReady?.();
			}
		} finally {
			running = false;
		}
	};

	return {
		frameAt(time: number) {
			if (disposed || !Number.isFinite(time)) return undefined;
			const bucket = bucketOf(time);
			const cached = frames.get(bucket);
			if (cached) return cached;
			pending = bucket;
			void run();
			return undefined;
		},
		dispose() {
			disposed = true;
			pending = null;
			frames.clear();
			video = null;
		},
	};
}
