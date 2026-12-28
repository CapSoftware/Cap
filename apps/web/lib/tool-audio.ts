async function toolTrackTypes(file: File) {
	try {
		const { ALL_FORMATS, BlobSource, Input } = await import("mediabunny");
		const input = new Input({
			source: new BlobSource(file),
			formats: ALL_FORMATS,
		});
		try {
			return (await input.getTracks()).map((track) => track.type);
		} finally {
			input.dispose();
		}
	} catch {
		return null;
	}
}

export async function needsAudioTrack(file: File) {
	// If the browser supports a format the parser cannot read, keep the audio path.
	return (await toolTrackTypes(file))?.includes("audio") ?? true;
}

export async function isAudioOnly(file: File) {
	const tracks = await toolTrackTypes(file);
	return !!tracks?.includes("audio") && !tracks.includes("video");
}

export const audioCaptureError =
	"Could not record the audio. Try a different browser.";

export async function startToolAudio(
	context: AudioContext,
	signal: AbortSignal,
) {
	const running = () => context.state === "running";
	if (running()) return;
	let timeout: ReturnType<typeof setTimeout> | undefined;
	let abort: (() => void) | undefined;
	try {
		await Promise.race([
			context.resume(),
			new Promise<never>((_, reject) => {
				abort = () => reject(new Error(audioCaptureError));
				timeout = setTimeout(abort, 3_000);
				signal.addEventListener("abort", abort, { once: true });
			}),
		]);
		if (!running()) throw new Error(audioCaptureError);
	} catch {
		throw new Error(audioCaptureError);
	} finally {
		clearTimeout(timeout);
		if (abort) signal.removeEventListener("abort", abort);
	}
}
