export const GIF_TO_MP4_UNSUPPORTED_MESSAGE =
	"Your browser can't convert GIFs to MP4. Try using Chrome or Edge.";

const MICROSECONDS_PER_SECOND = 1_000_000;
// Browsers play GIF frames with a delay of 10 ms or less at 100 ms, so the
// video keeps the speed people see when they open the GIF.
const GIF_MIN_FRAME_DURATION_US = 10_000;
const GIF_DEFAULT_FRAME_DURATION_US = 100_000;

export interface MediaConversionOptions {
	signal: AbortSignal;
	onProgress: (progress: number) => void;
}

export const isConversionCancelled = (error: unknown) =>
	error instanceof Error &&
	(error.name === "AbortError" || error.name === "ConversionCanceledError");

export const gifFrameDurationUs = (duration: number | null) =>
	duration === null || duration <= GIF_MIN_FRAME_DURATION_US
		? GIF_DEFAULT_FRAME_DURATION_US
		: duration;

export const evenDimension = (size: number) => Math.max(2, size - (size % 2));

const supportsGifToMp4 = async () =>
	typeof ImageDecoder !== "undefined" &&
	typeof VideoEncoder !== "undefined" &&
	typeof OffscreenCanvas !== "undefined" &&
	(await ImageDecoder.isTypeSupported("image/gif"));

export const convertGifToMp4 = async (
	file: Blob,
	{ signal, onProgress }: MediaConversionOptions,
): Promise<Blob> => {
	if (!(await supportsGifToMp4())) {
		throw new Error(GIF_TO_MP4_UNSUPPORTED_MESSAGE);
	}

	const mediabunny = await import("mediabunny");
	const decoder = new ImageDecoder({ data: file.stream(), type: "image/gif" });

	try {
		await decoder.tracks.ready;
		await decoder.completed;
		const frameCount = decoder.tracks.selectedTrack?.frameCount ?? 0;
		if (frameCount === 0) {
			throw new Error("This GIF has no frames to convert.");
		}

		const firstFrame = await decoder.decode({ frameIndex: 0 });
		const width = evenDimension(firstFrame.image.displayWidth);
		const height = evenDimension(firstFrame.image.displayHeight);
		firstFrame.image.close();

		if (!(await mediabunny.canEncodeVideo("avc", { width, height }))) {
			throw new Error(GIF_TO_MP4_UNSUPPORTED_MESSAGE);
		}

		const canvas = new OffscreenCanvas(width, height);
		const context = canvas.getContext("2d");
		if (!context) {
			throw new Error("Failed to get canvas context");
		}

		const output = new mediabunny.Output({
			format: new mediabunny.Mp4OutputFormat({ fastStart: "in-memory" }),
			target: new mediabunny.BufferTarget(),
		});
		const videoSource = new mediabunny.VideoSampleSource({
			codec: "avc",
			bitrate: mediabunny.QUALITY_HIGH,
		});
		output.addVideoTrack(videoSource);

		try {
			await output.start();

			let timestampUs = 0;
			for (let frameIndex = 0; frameIndex < frameCount; frameIndex++) {
				signal.throwIfAborted();
				const { image } = await decoder.decode({ frameIndex });
				const durationUs = gifFrameDurationUs(image.duration);
				context.fillStyle = "#ffffff";
				context.fillRect(0, 0, width, height);
				context.drawImage(image, 0, 0, width, height);
				image.close();

				const sample = new mediabunny.VideoSample(canvas, {
					timestamp: timestampUs / MICROSECONDS_PER_SECOND,
					duration: durationUs / MICROSECONDS_PER_SECOND,
				});
				try {
					await videoSource.add(sample);
				} finally {
					sample.close();
				}

				timestampUs += durationUs;
				onProgress((frameIndex + 1) / frameCount);
			}

			videoSource.close();
			await output.finalize();
		} catch (error) {
			await output.cancel();
			throw error;
		}

		signal.throwIfAborted();
		if (!output.target.buffer) {
			throw new Error("The MP4 file could not be created.");
		}
		return new Blob([output.target.buffer], { type: "video/mp4" });
	} finally {
		decoder.close();
	}
};

export const convertMp4ToMov = async (
	file: Blob,
	{ signal, onProgress }: MediaConversionOptions,
): Promise<Blob> => {
	const mediabunny = await import("mediabunny");
	const input = new mediabunny.Input({
		source: new mediabunny.BlobSource(file),
		formats: mediabunny.ALL_FORMATS,
	});
	const output = new mediabunny.Output({
		format: new mediabunny.MovOutputFormat({ fastStart: "in-memory" }),
		target: new mediabunny.BufferTarget(),
	});

	let conversion: Awaited<
		ReturnType<typeof mediabunny.Conversion.init>
	> | null = null;
	const cancel = () => {
		void conversion?.cancel();
	};

	try {
		// Starting at the earliest packet (AAC priming sits before zero) keeps
		// every track on the copy path. Trimming at zero re-encodes the audio.
		const firstTimestamp = await input.getFirstTimestamp();
		conversion = await mediabunny.Conversion.init({
			input,
			output,
			trim: { start: Math.min(firstTimestamp, 0) },
			showWarnings: false,
		});
		const droppedMedia = conversion.discardedTracks.some(
			({ track }) => track.isVideoTrack() || track.isAudioTrack(),
		);
		if (!conversion.isValid || droppedMedia) {
			throw new Error(
				"This MP4 file has video or audio that can't be copied into a MOV file.",
			);
		}

		conversion.onProgress = (progress) => onProgress(progress);
		signal.throwIfAborted();
		signal.addEventListener("abort", cancel, { once: true });
		await conversion.execute();
		signal.throwIfAborted();

		if (!output.target.buffer) {
			throw new Error("The MOV file could not be created.");
		}
		return new Blob([output.target.buffer], { type: "video/quicktime" });
	} finally {
		signal.removeEventListener("abort", cancel);
		input.dispose();
	}
};

export const MP4_TO_MP3_NO_AUDIO_MESSAGE = "This video has no audio track.";

export const convertMp4ToMp3 = async (
	file: Blob,
	{ signal, onProgress }: MediaConversionOptions,
): Promise<Blob> => {
	const mediabunny = await import("mediabunny");
	// Browsers can't encode MP3 through WebCodecs, so use LAME instead.
	if (!(await mediabunny.canEncodeAudio("mp3"))) {
		const { registerMp3Encoder } = await import("@mediabunny/mp3-encoder");
		registerMp3Encoder();
	}

	const input = new mediabunny.Input({
		source: new mediabunny.BlobSource(file),
		formats: mediabunny.ALL_FORMATS,
	});
	const output = new mediabunny.Output({
		format: new mediabunny.Mp3OutputFormat(),
		target: new mediabunny.BufferTarget(),
	});

	let conversion: Awaited<
		ReturnType<typeof mediabunny.Conversion.init>
	> | null = null;
	const cancel = () => {
		void conversion?.cancel();
	};

	try {
		conversion = await mediabunny.Conversion.init({
			input,
			output,
			video: { discard: true },
			showWarnings: false,
		});
		if (!conversion.isValid) {
			throw new Error(
				(await input.getPrimaryAudioTrack())
					? "Your browser can't decode this video's audio."
					: MP4_TO_MP3_NO_AUDIO_MESSAGE,
			);
		}

		conversion.onProgress = (progress) => onProgress(progress);
		signal.throwIfAborted();
		signal.addEventListener("abort", cancel, { once: true });
		await conversion.execute();
		signal.throwIfAborted();

		if (!output.target.buffer) {
			throw new Error("The MP3 file could not be created.");
		}
		return new Blob([output.target.buffer], { type: "audio/mpeg" });
	} catch (error) {
		// Cancelling mid-write can reject with the output's "Output has been
		// canceled." error, so report the abort instead.
		signal.throwIfAborted();
		throw error;
	} finally {
		signal.removeEventListener("abort", cancel);
		input.dispose();
	}
};
