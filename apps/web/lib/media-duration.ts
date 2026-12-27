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
 * Safari reports NaN instead until it has read the whole file, so this waits
 * for that without seeking. Load the media with preload="auto", because with
 * "metadata" Safari can stop reading before it finds the duration.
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
	if (media.duration <= 0) return Promise.reject(unreadable());

	return new Promise((resolve, reject) => {
		let rewinding = false;
		let waitingForDuration = Number.isNaN(media.duration);
		let waitingForRange = waitingForDuration;
		const cleanup = () => {
			clearTimeout(timeout);
			media.removeEventListener("durationchange", onProgress);
			media.removeEventListener("progress", onProgress);
			media.removeEventListener("loadeddata", onProgress);
			media.removeEventListener("canplay", onProgress);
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
		const onProgress = () => {
			if (!isUsable(media.duration)) {
				if (waitingForDuration && Number.isNaN(media.duration)) return;
				waitingForDuration = false;
				if (media.duration !== Number.POSITIVE_INFINITY || rewinding) {
					onFailure();
					return;
				}
				if (media.seeking) return;
				if (waitingForRange) {
					if (media.seekable.length === 0) return;
					waitingForRange = false;
					media.currentTime = Number.MAX_SAFE_INTEGER;
				}
				if (!media.seeking) onFailure();
			} else if (!rewinding) {
				if (
					waitingForDuration ||
					(!media.seeking &&
						media.seekable.length === 0 &&
						media.currentTime === 0)
				) {
					cleanup();
					resolve(media.duration);
					return;
				}
				rewinding = true;
				media.currentTime =
					media.seekable.length > 0 ? media.seekable.start(0) : 0;
			}
			if (rewinding && !media.seeking) {
				cleanup();
				resolve(media.duration);
			}
		};

		const timeout = setTimeout(onFailure, timeoutMs);
		media.addEventListener("durationchange", onProgress);
		media.addEventListener("progress", onProgress);
		media.addEventListener("loadeddata", onProgress);
		media.addEventListener("canplay", onProgress);
		media.addEventListener("seeked", onProgress);
		media.addEventListener("error", onFailure);
		media.addEventListener("emptied", onFailure);
		signal?.addEventListener("abort", onAbort);
		if (!waitingForDuration) {
			media.currentTime = Number.MAX_SAFE_INTEGER;
			waitingForRange = !media.seeking && media.seekable.length === 0;
		}
		onProgress();
	});
}
