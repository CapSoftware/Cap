import type { Input } from "mediabunny";

async function checkToolTracks(
	file: File,
	check: (input: Input) => Promise<boolean>,
) {
	try {
		const { ALL_FORMATS, BlobSource, Input } = await import("mediabunny");
		const input = new Input({
			source: new BlobSource(file),
			formats: ALL_FORMATS,
		});
		try {
			return await check(input);
		} finally {
			input.dispose();
		}
	} catch {
		// If the browser supports a format the parser cannot read, keep the audio path.
		return true;
	}
}

export async function needsAudioTrack(file: File) {
	return checkToolTracks(
		file,
		async (input) => (await input.getAudioTracks()).length > 0,
	);
}

export async function canRecordAudioOnly(file: File) {
	return checkToolTracks(file, async (input) => {
		const { EncodedPacketSink } = await import("mediabunny");
		const options = { metadataOnly: true };
		// A cover can be a video track with just one picture.
		for (const track of await input.getVideoTracks()) {
			const sink = new EncodedPacketSink(track);
			const first = await sink.getFirstPacket(options);
			if (first && (await sink.getNextPacket(first, options))) return false;
		}
		return true;
	});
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
