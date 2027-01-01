import type {
	ConversionOptions,
	ConversionVideoOptions,
	InputVideoTrack,
} from "mediabunny";
import { createAvcOptions } from "./avc-encoder";
import { initVideoConversion } from "./last-picture";
import { checkMp4, createMediaOutput, INCOMPLETE } from "./mp4-output";
import { getMp4Trim } from "./mp4-presentation";
import { applyPlaybackColor } from "./playback-color";
import { runMediaConversion } from "./run-media-conversion";
import { webmToAvc } from "./webm-frames";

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

export const convertMp4ToMov = (file: Blob, options: MediaConversionOptions) =>
	convertMp4(file, "mov", options);

export const convertMp4ToWebm = (file: Blob, options: MediaConversionOptions) =>
	convertMp4(file, "webm", options);

export const convertVideoToMp4 = (
	file: Blob,
	options: MediaConversionOptions,
) => convertMp4(file, "mp4", options);

export const MP4_TO_MP3_NO_AUDIO_MESSAGE = "This video has no audio track.";

export const convertMp4ToMp3 = async (
	file: Blob,
	{ signal, onProgress }: MediaConversionOptions,
): Promise<Blob> => {
	signal.throwIfAborted();
	const mediabunny = await import("mediabunny");
	if (!(await mediabunny.canEncodeAudio("mp3"))) {
		const { registerMp3Encoder } = await import("@mediabunny/mp3-encoder");
		registerMp3Encoder();
	}
	signal.throwIfAborted();

	const input = new mediabunny.Input({
		source: new mediabunny.BlobSource(file),
		formats: mediabunny.ALL_FORMATS,
	});
	const output = new mediabunny.Output({
		format: new mediabunny.Mp3OutputFormat(),
		target: new mediabunny.BufferTarget(),
	});

	try {
		if (!(await input.getTracks()).length) throw new Error(INCOMPLETE);
		const audio = await input.getPrimaryAudioTrack();
		if (!audio) throw new Error(MP4_TO_MP3_NO_AUDIO_MESSAGE);
		// A crash can leave only the header, or half the header of a fragment.
		if (!(await input.computeDuration().catch(() => 0)))
			throw new Error(INCOMPLETE);
		const sink = new mediabunny.EncodedPacketSink(audio);
		const first = await sink.getFirstPacket({ metadataOnly: true });
		if (!first) throw new Error(MP4_TO_MP3_NO_AUDIO_MESSAGE);
		const last = await sink.getPacket(Infinity);
		if (!last) {
			// Recordings in fragments stay readable up to a crash. They state no
			// length, or in Chrome one that is too short.
			const stated = (await audio.getDurationFromMetadata()) ?? first.timestamp;
			if (!(await sink.getPacket(stated))) throw new Error(INCOMPLETE);
		}
		const visibleEnds = new Map<number, number>();
		// The picture can be cut shorter than the sound.
		await getMp4Trim(
			file,
			{ getFormat: () => input.getFormat(), getTracks: async () => [audio] },
			signal,
			visibleEnds,
		);
		const end = visibleEnds.get(audio.id) ?? Infinity;
		// Chrome decodes joined recordings to more sound than they state, so a cut
		// that hides nothing would take away their real end.
		const hidden = !!last && last.timestamp + last.duration > end + 0.002;
		const conversion = await mediabunny.Conversion.init({
			input,
			output,
			tracks: "primary",
			// With a start, Mediabunny 1.49 fails on HE-AAC that begins late: the silence it
			// adds has another sample rate than the sound.
			trim: hidden ? { end } : undefined,
			video: { discard: true },
			audio: {
				bitrate: 192_000,
				// Otherwise Mediabunny 1.49 resamples surround sound to 48 kHz, which adds noise.
				numberOfChannels: Math.min(2, await audio.getNumberOfChannels()),
			},
			showWarnings: false,
		});
		if (!conversion.isValid) {
			throw new Error("Your browser can't decode this video's audio.");
		}
		await runMediaConversion(
			conversion,
			output,
			{ signal, onProgress },
			"Your browser can't convert this MP4 to MP3. Try the latest Chrome or Edge on a computer.",
		);
		if (!output.target.buffer?.byteLength) {
			throw new Error("The MP3 file could not be created.");
		}
		return new Blob([output.target.buffer], { type: "audio/mpeg" });
	} finally {
		input.dispose();
	}
};

async function webmVideoOptions(
	track: InputVideoTrack,
	file: Blob,
	signal: AbortSignal,
): Promise<ConversionVideoOptions> {
	const pixels = (await track.getCodedWidth()) * (await track.getCodedHeight());
	await applyPlaybackColor(track, file, signal);
	return {
		codec: "vp8",
		bitrate: Math.max(
			280_000,
			Math.round((4_500_000 * pixels) / (1920 * 1080)),
		),
		keyFrameInterval: 1.3333,
	};
}

async function convertMp4(
	file: Blob,
	target: "mov" | "webm" | "mp4",
	{ signal, onProgress }: MediaConversionOptions,
): Promise<Blob> {
	signal.throwIfAborted();
	const mediabunny = await import("mediabunny");
	signal.throwIfAborted();
	const input = new mediabunny.Input({
		source: new mediabunny.BlobSource(file),
		formats: mediabunny.ALL_FORMATS,
	});
	const stream =
		target === "mov"
			? null
			: createMediaOutput(mediabunny.StreamTarget, target);
	const output = new mediabunny.Output({
		format:
			target === "mp4"
				? new mediabunny.Mp4OutputFormat({ fastStart: false })
				: target === "webm"
					? new mediabunny.WebMOutputFormat()
					: new mediabunny.MovOutputFormat({ fastStart: "in-memory" }),
		target: stream?.target ?? new mediabunny.BufferTarget(),
	});

	const avc = createAvcOptions();
	let conversion: Awaited<
		ReturnType<typeof mediabunny.Conversion.init>
	> | null = null;
	const cancel = () => {
		void conversion?.cancel().catch(() => {});
	};

	try {
		signal.throwIfAborted();
		const fromWebm =
			target === "mp4" &&
			(await input.getFormat()) instanceof mediabunny.MatroskaInputFormat;
		const visibleEnds = new Map<number, number>();
		const trim = await getMp4Trim(file, input, signal, visibleEnds);
		signal.throwIfAborted();
		if ((trim || fromWebm) && target !== "webm") {
			const track = await input.getPrimaryVideoTrack();
			if (track) await applyPlaybackColor(track, file, signal);
		}
		const start = trim ? 0 : Math.min(await input.getFirstTimestamp(), 0);
		signal.throwIfAborted();
		const range = trim ?? { start };
		const videoEnds = new Map<number, number>();
		const options: ConversionOptions = {
			input,
			output,
			trim: range,
			...(target === "mp4"
				? {
						tracks: "all",
						video: async (track) => {
							if (fromWebm) return webmToAvc(track, avc);
							if (!trim && (await track.getCodec()) === "hevc") {
								const { primaries, transfer, matrix } =
									await track.getColorSpace();
								const safari = /^((?!chrome|android).)*safari/i.test(
									navigator.userAgent,
								);
								if (
									!primaries ||
									!transfer ||
									!matrix ||
									safari ||
									!(await track.canDecode()) ||
									!(await mediabunny.canEncodeVideo("avc", {
										width: await track.getCodedWidth(),
										height: await track.getCodedHeight(),
									}))
								)
									return { codec: "hevc" };
							}
							return {
								codec: "avc",
								...(trim ? await avc.forTrack(track) : undefined),
								forceTranscode: !!trim,
							};
						},
						audio: { codec: "aac", forceTranscode: !!trim },
					}
				: target === "webm"
					? {
							video: (track) => webmVideoOptions(track, file, signal),
							audio: { codec: "opus" },
						}
					: trim && {
							video: async (track) => ({
								...(await avc.forTrack(track)),
								forceTranscode: true,
							}),
							audio: { forceTranscode: true },
						}),
			showWarnings: false,
		};
		conversion = await (target === "webm"
			? mediabunny.Conversion.init(options)
			: initVideoConversion(options, videoEnds, visibleEnds));
		if (signal.aborted) {
			cancel();
			signal.throwIfAborted();
		}
		const droppedMedia = conversion.discardedTracks.some(
			({ track }) => track.isVideoTrack() || track.isAudioTrack(),
		);
		if (!conversion.isValid || droppedMedia) {
			if (
				fromWebm &&
				conversion.discardedTracks.some(
					({ track, reason }) =>
						track.isAudioTrack() && reason === "no_encodable_target_codec",
				)
			)
				throw new Error(
					"This browser can't create MP4 sound. Try Chrome, Edge or Safari on a computer.",
				);
			if (target === "webm") {
				throw new Error(
					"Your browser can't convert this MP4 to WebM with all its video and audio tracks.",
				);
			}
			throw new Error(
				target === "mp4"
					? "Your browser can't convert this video with all its tracks to MP4."
					: "This MP4 file has video or audio that can't be copied into a MOV file.",
			);
		}

		if (trim || stream) {
			await runMediaConversion(
				conversion,
				output,
				{ signal, onProgress },
				target === "webm"
					? "Your browser can't convert this MP4 to WebM. Try the latest Chrome or Edge on a computer."
					: trim
						? "Your browser can't convert this trimmed video. Try the latest Chrome or Edge on a computer."
						: `Your browser can't convert this ${fromWebm ? "WebM" : "MOV"} to MP4. Try the latest Chrome or Edge on a computer.`,
			);
		} else {
			signal.addEventListener("abort", cancel, { once: true });
			conversion.onProgress = (progress) => {
				if (!signal.aborted) onProgress(progress);
			};
			await conversion.execute();
		}
		signal.throwIfAborted();

		if (stream) {
			const result = stream.finish();
			if (target === "mp4") {
				await checkMp4(input, result, { ...range, videoEnds }, signal);
				signal.throwIfAborted();
			}
			return result;
		}
		if (!("buffer" in output.target) || !output.target.buffer)
			throw new Error("The MOV file could not be created.");
		return new Blob([output.target.buffer], { type: "video/quicktime" });
	} finally {
		await avc.close();
		signal.removeEventListener("abort", cancel);
		input.dispose();
	}
}
