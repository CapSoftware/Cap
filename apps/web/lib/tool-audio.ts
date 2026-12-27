export async function needsAudioTrack(file: File): Promise<boolean> {
	try {
		const { ALL_FORMATS, BlobSource, Input } = await import("mediabunny");
		const input = new Input({
			source: new BlobSource(file),
			formats: ALL_FORMATS,
		});
		try {
			return (await input.getAudioTracks()).length > 0;
		} finally {
			input.dispose();
		}
	} catch {
		// If the browser supports a format the parser cannot read, keep the audio path.
		return true;
	}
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
