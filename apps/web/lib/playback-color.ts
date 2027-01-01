import type { InputVideoTrack } from "mediabunny";

async function playbackColor(file: Blob, signal: AbortSignal) {
	if (typeof VideoFrame === "undefined" || typeof document === "undefined")
		return;
	const video = document.createElement("video");
	const url = URL.createObjectURL(file);
	try {
		const ready = await new Promise<boolean>((resolve) => {
			const finish = (loaded: boolean) => {
				clearTimeout(timer);
				signal.removeEventListener("abort", stop);
				video.onloadeddata = video.onerror = null;
				resolve(loaded);
			};
			const stop = () => finish(false);
			const timer = setTimeout(stop, 3000);
			signal.addEventListener("abort", stop, { once: true });
			video.onerror = stop;
			video.onloadeddata = () => finish(true);
			try {
				video.muted = true;
				video.preload = "auto";
				video.src = url;
			} catch {
				stop();
			}
		});
		if (!ready || signal.aborted) return;
		const frame = new VideoFrame(video);
		try {
			return frame.colorSpace.toJSON();
		} finally {
			frame.close();
		}
	} finally {
		URL.revokeObjectURL(url);
		video.removeAttribute("src");
		video.load();
	}
}

function isSdr(space: VideoColorSpaceInit) {
	return (
		(space.matrix === "bt709" || space.matrix === "smpte170m") &&
		(space.transfer === "bt709" || space.transfer === "smpte170m") &&
		(space.primaries === "bt709" || space.primaries === "smpte170m")
	);
}

export async function applyPlaybackColor(
	track: Pick<InputVideoTrack, "getColorSpace" | "getDecoderConfig"> & {
		input: { getVideoTracks(): Promise<readonly unknown[]> };
	},
	file: Blob,
	signal: AbortSignal,
) {
	signal.throwIfAborted();
	const declared = await track.getColorSpace();
	signal.throwIfAborted();
	if (Object.values(declared).some((value) => value != null)) return;
	if ((await track.input.getVideoTracks()).length !== 1) return;
	signal.throwIfAborted();
	const space = await playbackColor(file, signal).catch(() => undefined);
	signal.throwIfAborted();
	if (["pq", "hlg"].includes(space?.transfer ?? "")) return "hdr";
	if (!space || !isSdr(space) || space.fullRange == null) return;
	const config = await track.getDecoderConfig();
	signal.throwIfAborted();
	if (!config) return;

	// Playback and WebCodecs can assume different matrices. Match playback before rotation or pixel aspect correction.
	track.getDecoderConfig = async () => ({ ...config, colorSpace: space });
}
