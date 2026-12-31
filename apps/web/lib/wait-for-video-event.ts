export function waitForVideoEvent(
	video: HTMLVideoElement,
	event: "loadedmetadata" | "loadeddata" | "seeked",
	start: () => void,
	signal: AbortSignal,
) {
	return new Promise<void>((resolve, reject) => {
		const cleanup = () => {
			video.removeEventListener(event, onReady);
			video.removeEventListener("error", onError);
			signal.removeEventListener("abort", onAbort);
		};
		const onAbort = () => {
			cleanup();
			reject(signal.reason);
		};
		const onReady = () => {
			cleanup();
			resolve();
		};
		const onError = () => {
			cleanup();
			reject(
				new Error("Your browser could not read this video for GIF conversion."),
			);
		};
		signal.throwIfAborted();
		signal.addEventListener("abort", onAbort);
		video.addEventListener(event, onReady);
		video.addEventListener("error", onError);
		try {
			start();
			if (
				event === "seeked" &&
				!video.seeking &&
				video.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA
			) {
				onReady();
			}
		} catch (error) {
			cleanup();
			reject(error);
		}
	});
}
