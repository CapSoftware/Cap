import {
	ALL_FORMATS,
	BlobSource,
	Conversion,
	canEncodeAudio,
	canEncodeVideo,
	Input,
	Mp4OutputFormat,
	Output,
	StreamTarget,
	WebMOutputFormat,
} from "mediabunny";
import { createAvcOptions } from "./avc-encoder";
import type { MediaConversionOptions } from "./media-converters";
import { createMediaOutput } from "./mp4-output";
import { getMp4Trim } from "./mp4-presentation";
import { applyPlaybackColor } from "./playback-color";
import { runMediaConversion } from "./run-media-conversion";
import { measureAacDelay, trimAacDelay } from "./trim-aac";
import { trimBrowser } from "./trim-browser";
import { firstBlock } from "./trim-sound";
import { checkAudio, checkFrames, inspect, plan } from "./trim-timeline";
import { normalizeVp8Color } from "./trim-webm";

export type Decline =
	| "format"
	| "clock"
	| "codec"
	| "tracks"
	| "selection"
	| "encode"
	| "check"
	| "idle";
export type Clock = "picture" | "sound" | "length";
export type TrimResult =
	| { blob: Blob; type: "mp4" | "webm" }
	| { decline: Exclude<Decline, "clock"> }
	| { decline: "clock"; clock: Clock };

export function chooseRate(
	width: number,
	height: number,
	source: number,
	webm: boolean,
) {
	const quality =
		Math.ceil(
			6000 * ((width * height) / (1920 * 1080)) ** 0.95 * (webm ? 1.2 : 1),
		) * 1000;
	return Math.min(quality, Math.max(3000000, Math.round(source * 1.2)));
}

type TrimOptions = MediaConversionOptions & { previewDuration: number };

export async function trimVideo(
	file: File,
	start: number,
	end: number,
	{ signal, onProgress, previewDuration }: TrimOptions,
): Promise<TrimResult> {
	signal.throwIfAborted();
	const stop = new AbortController();
	const cancel = () => stop.abort(signal.reason);
	signal.addEventListener("abort", cancel, { once: true });
	let idle = 0;
	let output: Output | undefined;
	let finishing = false;
	let previous = 0;
	const timer = setInterval(() => {
		if (document.hidden) return;
		if (
			!finishing &&
			(output?.state === "finalizing" || output?.state === "finalized")
		) {
			finishing = true;
			idle = 0;
		}
		if (++idle >= (finishing ? 120 : 30)) stop.abort(new Error("Trim stalled"));
	}, 1000);
	const stopped = new Promise<TrimResult>((resolve, reject) => {
		stop.signal.addEventListener(
			"abort",
			() => {
				if (signal.aborted) reject(signal.reason);
				else resolve({ decline: "idle" });
			},
			{ once: true },
		);
	});
	try {
		return await Promise.race([
			convert(file, start, end, {
				previewDuration,
				onOutput(value) {
					output = value;
				},
				signal: stop.signal,
				onProgress(value) {
					if (stop.signal.aborted || value <= previous) return;
					previous = value;
					idle = 0;
					onProgress(value);
				},
			}),
			stopped,
		]);
	} finally {
		clearInterval(timer);
		signal.removeEventListener("abort", cancel);
	}
}

async function convert(
	file: File,
	start: number,
	end: number,
	{
		signal,
		onProgress,
		previewDuration,
		onOutput,
	}: TrimOptions & { onOutput: (output: Output) => void },
): Promise<TrimResult> {
	signal.throwIfAborted();
	if (!Number.isFinite(start + end) || start < 0 || end <= start)
		return { decline: "selection" };
	if (
		typeof VideoEncoder === "undefined" &&
		typeof AudioEncoder === "undefined"
	)
		return { decline: "codec" };
	let stage: Exclude<Decline, "clock"> = "format";
	const input = new Input({
		formats: ALL_FORMATS,
		source: new BlobSource(file),
	});
	const encoder = createAvcOptions();
	signal.addEventListener("abort", () => input.dispose(), { once: true });
	try {
		const { mimeType } = await input.getFormat();
		if (mimeType !== "video/mp4" && mimeType !== "video/quicktime")
			return { decline: "format" };
		const visibleEnds = new Map<number, number>();
		const range = await getMp4Trim(file, input, signal, visibleEnds);
		const trim = {
			start: Math.max(start, range?.start ?? 0),
			end: Math.min(end, range?.end ?? Infinity),
		};
		if (trim.end <= trim.start) return { decline: "selection" };
		stage = "tracks";
		const tracks = await input.getTracks();
		const av = tracks.filter((t) => t.isAudioTrack() || t.isVideoTrack());
		const video = await input.getPrimaryVideoTrack();
		const sourceSound = await input.getPrimaryAudioTrack();
		// Some players shift a late track to zero without changing the movie length.
		const pictureStart = video ? await video.getFirstTimestamp() : 0;
		if (!Number.isFinite(pictureStart) || Math.abs(pictureStart) > 0.001)
			return { decline: "clock", clock: "picture" };
		const soundStart = sourceSound ? await sourceSound.getFirstTimestamp() : 0;
		const soundCodec = await sourceSound?.getCodec();
		if (soundCodec === "ac3" || soundCodec === "eac3")
			return { decline: "codec" };
		const aac = soundCodec === "aac";
		if (
			!Number.isFinite(soundStart) ||
			soundStart > 0.001 ||
			soundStart < (aac ? -0.05 : -0.001)
		)
			return { decline: "clock", clock: "sound" };
		const duration = range?.end ?? (await input.computeDuration(av));
		if (
			!Number.isFinite(duration) ||
			!Number.isFinite(previewDuration) ||
			Math.abs(duration - previewDuration) > 0.1 + 1e-7
		)
			return { decline: "clock", clock: "length" };
		const soundEnd = sourceSound
			? Math.min(
					trim.end,
					visibleEnds.get(sourceSound.id) ?? Infinity,
					await sourceSound.computeDuration(),
				)
			: 0;
		const audio =
			soundStart < soundEnd && soundEnd > trim.start ? sourceSound : null;
		if (!audio && !video) return { decline: "selection" };

		if (av.length !== Number(!!sourceSound) + Number(!!video))
			return { decline: "tracks" };
		stage = "codec";
		if (video) {
			if (
				(await video.hasHighDynamicRange()) ||
				!(await video.canDecode()) ||
				(await applyPlaybackColor(video, file, signal)) === "hdr"
			)
				return { decline: "codec" };
		}
		if (audio && !(await audio.canDecode())) return { decline: "codec" };
		let canVideo = video
			? await canEncodeVideo("avc", {
					width: await video.getCodedWidth(),
					height: await video.getCodedHeight(),
				})
			: true;
		const targetRate = 48000;
		const targetChannels = audio
			? Math.min(2, await audio.getNumberOfChannels())
			: 0;
		let canAudio = audio
			? await canEncodeAudio("aac", {
					numberOfChannels: targetChannels,
					sampleRate: targetRate,
				})
			: true;
		const webm = !!video && (!canVideo || !canAudio);
		if (webm && trimBrowser(navigator) !== "firefox")
			return { decline: "codec" };
		if (webm) {
			canVideo = await canEncodeVideo("vp8", {
				width: await video.getCodedWidth(),
				height: await video.getCodedHeight(),
			});
			if (audio)
				canAudio = await canEncodeAudio("opus", {
					numberOfChannels: targetChannels,
					sampleRate: 48000,
				});
		}
		if (!canVideo || !canAudio) return { decline: "codec" };
		const type = webm ? "webm" : "mp4";
		const chunks = createMediaOutput(StreamTarget, type);
		const output = new Output({
			format: webm
				? new WebMOutputFormat()
				: new Mp4OutputFormat({ fastStart: false }),
			target: chunks.target,
		});
		stage = "selection";
		signal.throwIfAborted();
		const expected = await plan(video, audio, trim, signal, soundEnd);
		const observed: number[] = [];
		const trace = { frames: 0, sum: 0, rate: 0 };
		stage = "codec";
		const lag =
			audio && !webm ? await measureAacDelay(targetChannels, signal) : null;
		signal.throwIfAborted();
		const lead = lag ? 1024 : 0;
		const span = trim.end - trim.start;
		const visibleStart = audio ? Math.max(0, soundStart - trim.start) : 0;
		const visibleEnd = audio ? soundEnd - trim.start : 0;
		const pack = firstBlock(lead, span, visibleStart, visibleEnd);
		const ahead =
			audio && aac ? Math.max(0, Math.min(0.1, trim.start - soundStart)) : 0;
		// Decode a little AAC before the cut so the first wanted samples have
		// their overlap history. Both processors drop that prefix before encoding.
		const decodeStart = trim.start - ahead;
		const skipFirst =
			expected.firstPicture !== undefined &&
			expected.firstPicture > decodeStart + 1e-7;
		const conversion = await Conversion.init({
			input,
			output,
			trim: { start: decodeStart, end: trim.end },
			video: async (track) => {
				const options = webm ? null : await encoder.forTrack(track);

				const chosen = chooseRate(
					await track.getCodedWidth(),
					await track.getCodedHeight(),
					expected.sourceRate,
					webm,
				);
				const bitrate = options ? Math.round(chosen / 2) : chosen;
				return {
					...options,
					bitrate,
					codec: webm ? "vp8" : "avc",
					forceTranscode: true,
					process: (sample) => {
						// Conversion moves the first decoded timestamp to zero but keeps
						// the whole frame duration, even on a variable-rate track.
						if (sample.timestamp === 0 && skipFirst) return null;
						const stamp = sample.timestamp - ahead;
						if (stamp + sample.duration <= 1e-7) return null;
						const shown = Math.max(0, stamp);
						sample.setTimestamp(shown);
						const rest = trim.end - trim.start - sample.timestamp;
						if (rest <= 0) return null;
						const wanted = expected.video[observed.length + 1];
						if (sample.timestamp === 0 && wanted && wanted < sample.duration)
							sample.setDuration(wanted);
						if (sample.duration > rest) sample.setDuration(rest);
						observed.push(sample.timestamp, sample.duration);
						return options?.process?.(sample) ?? sample;
					},
				};
			},
			audio: !audio
				? { discard: true }
				: {
						forceTranscode: true,
						sampleRate: targetRate,
						numberOfChannels: targetChannels,
						process: (sample) => {
							const startTick = Math.round(
								(sample.timestamp - ahead) * sample.sampleRate,
							);
							const skip = Math.max(
								0,
								Math.round(visibleStart * sample.sampleRate) - startTick,
							);
							if (skip >= sample.numberOfFrames) return null;
							const selected = skip ? sample.trim(skip) : sample;
							selected.setTimestamp((startTick + skip) / sample.sampleRate);
							try {
								trace.rate = sample.sampleRate;
								const base = startTick + skip;
								const count = Math.max(
									0,
									Math.min(
										selected.numberOfFrames,
										Math.round(visibleEnd * sample.sampleRate) - base,
									),
								);
								if (count) {
									trace.frames = base + count;
									trace.sum += count;
								}
								return pack(selected);
							} finally {
								if (selected !== sample) selected.close();
							}
						},
						codec: webm ? "opus" : "aac",
						bitrate: webm ? 128000 : 192000,
					},
			showWarnings: false,
		});
		if (
			!conversion.isValid ||
			conversion.discardedTracks.some(
				(t) => t.track.isVideoTrack() || (audio && t.track.isAudioTrack()),
			)
		)
			throw new Error("unsupported tracks");
		stage = "encode";
		signal.throwIfAborted();
		onOutput(output);
		await runMediaConversion(
			conversion,
			output,
			{ signal, onProgress, watchIdle: false },
			"Could not complete",
		);
		const blob = chunks.finish();
		stage = "check";
		checkAudio(expected, trace);
		checkFrames(expected.video, observed, 0.00001);
		const blobOut = webm
			? await normalizeVp8Color(blob)
			: lag
				? await trimAacDelay(blob, span, { ...lag, start: lag.start + lead })
				: blob;
		signal.throwIfAborted();
		await inspect(blobOut, expected, webm, signal, trace.rate);
		signal.throwIfAborted();
		return { blob: blobOut, type };
	} catch {
		signal.throwIfAborted();
		return { decline: stage };
	} finally {
		try {
			await encoder.close();
		} finally {
			input.dispose();
		}
	}
}
