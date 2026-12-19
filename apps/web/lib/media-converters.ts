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
	signal.throwIfAborted();
	if (!(await supportsGifToMp4())) {
		throw new Error(GIF_TO_MP4_UNSUPPORTED_MESSAGE);
	}
	signal.throwIfAborted();

	const mediabunny = await import("mediabunny");
	signal.throwIfAborted();
	const decoder = new ImageDecoder({ data: file.stream(), type: "image/gif" });

	try {
		await decoder.tracks.ready;
		await decoder.completed;
		signal.throwIfAborted();
		const frameCount = decoder.tracks.selectedTrack?.frameCount ?? 0;
		if (frameCount === 0) {
			throw new Error("This GIF has no frames to convert.");
		}

		const firstFrame = await decoder.decode({ frameIndex: 0 });
		const width = evenDimension(firstFrame.image.displayWidth);
		const height = evenDimension(firstFrame.image.displayHeight);
		firstFrame.image.close();
		signal.throwIfAborted();

		if (!(await mediabunny.canEncodeVideo("avc", { width, height }))) {
			throw new Error(GIF_TO_MP4_UNSUPPORTED_MESSAGE);
		}
		signal.throwIfAborted();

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
			signal.throwIfAborted();

			let timestampUs = 0;
			for (let frameIndex = 0; frameIndex < frameCount; frameIndex++) {
				signal.throwIfAborted();
				const { image } = await decoder.decode({ frameIndex });
				if (signal.aborted) {
					image.close();
					signal.throwIfAborted();
				}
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

				signal.throwIfAborted();
				timestampUs += durationUs;
				if (!signal.aborted) {
					onProgress((frameIndex + 1) / frameCount);
				}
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
	signal.throwIfAborted();
	const mediabunny = await import("mediabunny");
	signal.throwIfAborted();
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
		signal.throwIfAborted();
		// Starting at the earliest packet (AAC priming sits before zero) keeps
		// every track on the copy path. Trimming at zero re-encodes the audio.
		const firstTimestamp = await input.getFirstTimestamp();
		signal.throwIfAborted();
		conversion = await mediabunny.Conversion.init({
			input,
			output,
			trim: { start: Math.min(firstTimestamp, 0) },
			showWarnings: false,
		});
		signal.addEventListener("abort", cancel, { once: true });
		if (signal.aborted) {
			cancel();
			signal.throwIfAborted();
		}
		const droppedMedia = conversion.discardedTracks.some(
			({ track }) => track.isVideoTrack() || track.isAudioTrack(),
		);
		if (!conversion.isValid || droppedMedia) {
			throw new Error(
				"This MP4 file has video or audio that can't be copied into a MOV file.",
			);
		}

		conversion.onProgress = (progress) => {
			if (!signal.aborted) {
				onProgress(progress);
			}
		};
		signal.throwIfAborted();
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
