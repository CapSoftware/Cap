const DURATION_TIMEOUT_MS = 30_000;

const isUsable = (duration: number) =>
	Number.isFinite(duration) && duration > 0;

const unreadable = () => new Error("Could not read the video's duration");

/**
 * Resolves the duration of a media element whose metadata has loaded.
 *
 * WebM recorded with `MediaRecorder.start(timeslice)`, which the speed and
 * trim tools write, has no duration in its header, so the element reports
 * Infinity until playback reaches the end. Seeking past the end makes the
 * browser find the real duration, then this seeks back to the start.
 *
 * Safari can report NaN for those files instead. That is rejected rather than
 * waited on, because with preload="metadata" the duration may never arrive.
 */
export function resolveMediaDuration(
	media: HTMLMediaElement,
	{
		signal,
		timeoutMs = DURATION_TIMEOUT_MS,
	}: { signal?: AbortSignal; timeoutMs?: number } = {},
): Promise<number> {
	if (signal?.aborted) return Promise.reject(signal.reason);
	if (isUsable(media.duration)) return Promise.resolve(media.duration);
	if (media.duration !== Number.POSITIVE_INFINITY) {
		return Promise.reject(unreadable());
	}

	return new Promise((resolve, reject) => {
		let rewinding = false;
		const cleanup = () => {
			clearTimeout(timeout);
			media.removeEventListener("durationchange", onProgress);
			media.removeEventListener("seeked", onProgress);
			media.removeEventListener("error", onFailure);
			media.removeEventListener("emptied", onFailure);
			signal?.removeEventListener("abort", onAbort);
		};
		const onFailure = () => {
			cleanup();
			reject(unreadable());
		};
		const onAbort = () => {
			cleanup();
			reject(signal?.reason);
		};
		// Relies on seeking rather than currentTime, which already reads as the
		// target while the seek is still running.
		const onProgress = () => {
			if (!isUsable(media.duration)) {
				const stillLooking =
					media.duration === Number.POSITIVE_INFINITY && media.seeking;
				if (!stillLooking) onFailure();
			} else if (!rewinding) {
				rewinding = true;
				media.currentTime =
					media.seekable.length > 0 ? media.seekable.start(0) : 0;
			} else if (!media.seeking) {
				cleanup();
				resolve(media.duration);
			}
		};

		const timeout = setTimeout(onFailure, timeoutMs);
		media.addEventListener("durationchange", onProgress);
		media.addEventListener("seeked", onProgress);
		media.addEventListener("error", onFailure);
		media.addEventListener("emptied", onFailure);
		signal?.addEventListener("abort", onAbort);
		media.currentTime = Number.MAX_SAFE_INTEGER;
		// No event follows if the browser ignores the seek, as Firefox does for a
		// recording with a single frame.
		onProgress();
	});
}
