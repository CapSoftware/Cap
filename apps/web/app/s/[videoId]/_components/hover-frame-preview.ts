import { captureVideoFrameDataUrl } from "./video-frame-thumbnail";

/**
 * The seek bar's hover preview asks for the frame under the pointer, which is
 * rarely the frame the player shows, so capturing the player's own element gave
 * the tooltip the playback frame (#2936). This seeks a second video of the same
 * source instead and leaves the player where it is.
 */

/** Hover times within this many seconds share one capture. */
export const HOVER_PREVIEW_BUCKET_SECONDS = 0.5;

const MAX_CACHED_FRAMES = 64;

export interface HoverFramePreviewOptions {
	/** The source to capture from, read when the first frame is asked for. */
	source: () => string | null | undefined;
	/** Called once a frame the pointer asked for can be read again. */
	onReady?: () => void;
	createVideo?: () => HTMLVideoElement;
	capture?: (video: HTMLVideoElement) => string | undefined;
}

export interface HoverFramePreview {
	/** The frame at [time], when it has already been captured. */
	frameAt(time: number): string | undefined;
	dispose(): void;
}

export function createHoverFramePreview(
	options: HoverFramePreviewOptions,
): HoverFramePreview {
	const createVideo =
		options.createVideo ?? (() => document.createElement("video"));
	const capture =
		options.capture ??
		((video: HTMLVideoElement) => captureVideoFrameDataUrl({ video }));

	const frames = new Map<number, string>();
	let video: HTMLVideoElement | null = null;
	let pending: number | null = null;
	let seeking: number | null = null;
	let running = false;
	let disposed = false;

	const once = (element: HTMLVideoElement, event: string, timeoutMs: number) =>
		new Promise<boolean>((resolve) => {
			const settle = (value: boolean) => {
				clearTimeout(timer);
				element.removeEventListener(event, done);
				element.removeEventListener("error", failed);
				resolve(value);
			};
			const done = () => settle(true);
			const failed = () => settle(false);
			const timer = setTimeout(() => settle(false), timeoutMs);
			element.addEventListener(event, done);
			element.addEventListener("error", failed);
		});

	const ensureVideo = () => {
		if (video) return video;
		const source = options.source();
		if (!source) return null;
		const element = createVideo();
		element.crossOrigin = "anonymous";
		element.muted = true;
		element.playsInline = true;
		element.preload = "auto";
		element.src = source;
		video = element;
		return element;
	};

	const run = async () => {
		if (running) return;
		running = true;
		try {
			while (pending !== null && !disposed) {
				const bucket = pending;
				pending = null;
				if (frames.has(bucket)) continue;
				const element = ensureVideo();
				if (!element) break;
				const ready =
					element.readyState >= 1 ||
					(await once(element, "loadedmetadata", 8000));
				if (!ready || disposed) continue;
				seeking = bucket;
				try {
					element.currentTime = bucket * HOVER_PREVIEW_BUCKET_SECONDS;
				} catch {
					seeking = null;
					continue;
				}
				const seeked = await once(element, "seeked", 4000);
				seeking = null;
				if (!seeked || disposed) continue;
				const url = capture(element);
				if (!url) continue;
				if (frames.size >= MAX_CACHED_FRAMES) {
					const oldest = frames.keys().next();
					if (!oldest.done) frames.delete(oldest.value);
				}
				frames.set(bucket, url);
				if (pending === null) options.onReady?.();
			}
		} finally {
			running = false;
		}
	};

	return {
		frameAt(time: number) {
			if (disposed || !Number.isFinite(time)) return undefined;
			const bucket = Math.round(time / HOVER_PREVIEW_BUCKET_SECONDS);
			const cached = frames.get(bucket);
			if (cached) return cached;
			if (bucket === seeking) {
				pending = null;
				return undefined;
			}
			pending = bucket;
			void run();
			return undefined;
		},
		dispose() {
			disposed = true;
			pending = null;
			frames.clear();
			if (video) {
				video.removeAttribute("src");
				video.load();
			}
			video = null;
		},
	};
}
