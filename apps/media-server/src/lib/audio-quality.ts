import { createHash } from "node:crypto";
import { type BigIntStats, createReadStream } from "node:fs";
import { lstat, mkdtemp, rm } from "node:fs/promises";
import { isAbsolute, join } from "node:path";
import { z } from "zod";
import {
	type AudioQualityMeasurements,
	type AudioQualityProfile,
	planAudioQuality,
	validateAudioQualityMeasurements,
} from "./audio-quality-policy";
import { spawn } from "./media-spawn";
import { proveRecordingPackets } from "./recording-packet-proof";
import { registerSubprocess, unregisterSubprocess } from "./subprocess";
import { ensureTempDir, getTempDir } from "./temp-files";

const streamSchema = z.object({
	codec_type: z.string(),
	codec_name: z.string(),
	channels: z.number().int().optional(),
	sample_rate: z.string().optional(),
	duration: z.string().optional(),
	start_time: z.string().optional(),
});
type ProbedStream = z.infer<typeof streamSchema>;
const probeSchema = z.object({ streams: z.array(streamSchema) });
const loudnessSchema = z.object({
	input_i: z.string(),
	input_tp: z.string(),
	input_lra: z.string(),
});

// FFmpeg's ebur128 LRA histogram clamps LRA low to the -20 LU relative gate when fewer than 5 short-term blocks exist (<3.4s).
const EBUR128_MIN_DURATION_SECONDS = 4;

const localInputOptions = [
	"-protocol_whitelist",
	"file",
	"-format_whitelist",
	"mov,matroska,webm,avi,wav,mp3,flac,ogg,aac",
];

async function readBounded(
	stream: ReadableStream<Uint8Array>,
	limit: number,
): Promise<string> {
	const reader = stream.getReader();
	const chunks: Uint8Array[] = [];
	let size = 0;
	let exceeded = false;
	try {
		for (;;) {
			const { value, done } = await reader.read();
			if (done) break;
			size += value.byteLength;
			if (size > limit) exceeded = true;
			else chunks.push(value);
		}
	} finally {
		reader.releaseLock();
	}
	if (exceeded)
		throw new Error("Audio quality subprocess output exceeded limit");
	return Buffer.concat(chunks).toString("utf8");
}

async function run(
	args: string[],
	signal: AbortSignal,
	stdoutLimit = 1024 * 1024,
) {
	signal.throwIfAborted();
	const proc = registerSubprocess(
		spawn({ cmd: args, stdout: "pipe", stderr: "pipe", stdin: "ignore" }),
	);
	const abort = () => {
		if (proc.exitCode === null) proc.kill("SIGKILL");
	};
	signal.addEventListener("abort", abort, { once: true });
	if (signal.aborted) abort();
	try {
		const [stdout, stderr, code] = await Promise.all([
			readBounded(proc.stdout, stdoutLimit),
			readBounded(proc.stderr, 128 * 1024),
			proc.exited,
		]);
		signal.throwIfAborted();
		if (code !== 0) throw new Error(`Audio quality subprocess exited ${code}`);
		return { stdout, stderr };
	} finally {
		if (proc.exitCode === null) proc.kill("SIGKILL");
		await proc.exited;
		signal.removeEventListener("abort", abort);
		unregisterSubprocess(proc);
	}
}

function sameFileIdentity(before: BigIntStats, after: BigIntStats) {
	return (
		before.ino === after.ino &&
		before.dev === after.dev &&
		before.size === after.size &&
		before.mtimeNs === after.mtimeNs &&
		before.ctimeNs === after.ctimeNs
	);
}

async function statRegularFile(path: string, signal: AbortSignal) {
	signal.throwIfAborted();
	const stats = await lstat(path, { bigint: true });
	if (!stats.isFile()) throw new Error("Audio quality requires a regular file");
	return stats;
}

async function fingerprint(
	path: string,
	signal: AbortSignal,
	expectedBefore?: BigIntStats,
) {
	const before = await statRegularFile(path, signal);
	if (expectedBefore && !sameFileIdentity(expectedBefore, before))
		throw new Error("Audio quality source changed during processing");
	const hash = createHash("sha256");
	for await (const chunk of createReadStream(path, { signal }))
		hash.update(chunk);
	const after = await lstat(path, { bigint: true });
	if (!sameFileIdentity(before, after))
		throw new Error("Audio quality source changed during hashing");
	return hash.digest("hex");
}

async function allWithAbort<T extends readonly unknown[]>(
	signal: AbortSignal,
	tasks: { [K in keyof T]: (linkedSignal: AbortSignal) => Promise<T[K]> },
): Promise<T> {
	const controller = new AbortController();
	const linkedSignal = AbortSignal.any([signal, controller.signal]);
	let firstError: unknown;
	let hasError = false;
	const results = await Promise.all(
		tasks.map((task) =>
			task(linkedSignal).catch((error) => {
				if (!hasError) {
					hasError = true;
					firstError = error;
					controller.abort(error);
				}
				return undefined;
			}),
		),
	);
	if (hasError) throw firstError;
	return results as unknown as T;
}

async function probe(path: string, signal: AbortSignal) {
	const result = await run(
		[
			"ffprobe",
			"-v",
			"error",
			...localInputOptions,
			"-show_streams",
			"-of",
			"json",
			path,
		],
		signal,
	);
	return probeSchema.parse(JSON.parse(result.stdout)).streams;
}

async function hasContinuousAudioTimeline(
	path: string,
	measurements: AudioQualityMeasurements,
	startTime: number,
	signal: AbortSignal,
): Promise<boolean> {
	const result = await run(
		[
			"ffprobe",
			"-v",
			"error",
			"-select_streams",
			"a:0",
			"-show_entries",
			"frame=pts_time,nb_samples",
			"-of",
			"csv=p=0",
			...localInputOptions,
			path,
		],
		signal,
		8 * 1024 * 1024,
	);
	let samples = 0;
	for (const line of result.stdout.trim().split("\n")) {
		const fields = line.trim().split(",");
		if (fields.length !== 2 || !fields[0] || !fields[1]) return false;
		const pts = Number(fields[0]);
		const count = Number(fields[1]);
		if (
			!Number.isFinite(pts) ||
			!Number.isSafeInteger(count) ||
			count <= 0 ||
			Math.abs(pts - startTime - samples / measurements.sampleRate) >
				1 / measurements.sampleRate
		)
			return false;
		samples += count;
	}
	return samples === measurements.sampleCount;
}

function parseFfmpegNumber(value: string): number {
	const normalized = value.trim().toLowerCase();
	if (normalized === "-inf") return Number.NEGATIVE_INFINITY;
	if (normalized === "inf" || normalized === "+inf")
		return Number.POSITIVE_INFINITY;
	if (normalized === "nan" || normalized === "-nan" || normalized === "+nan")
		return Number.NaN;
	return Number(normalized);
}

function parseSampleCount(stderr: string): number {
	const matches = [
		...stderr.matchAll(
			/\[Parsed_astats_\d+ @ [^\]]+\]\s*Number of samples:\s*(\d+)/g,
		),
	];
	const last = matches.at(-1)?.[1];
	return last ? Number(last) : Number.NaN;
}

export function parseEbur128Summary(stderr: string): {
	lufs: number;
	truePeak: number;
	lra: number;
} {
	const matches = [
		...stderr.matchAll(/\[Parsed_ebur128_\d+ @ [^\]]+\]\s*Summary:/g),
	];
	const start = matches.at(-1)?.index;
	if (start === undefined)
		throw new Error("Audio quality ebur128 summary missing");
	const summary = stderr.slice(start);
	const integrated = summary.match(
		/Integrated loudness:\s*\r?\n\s*I:\s*([+-]?(?:\d+(?:\.\d+)?|inf|nan))\s*LUFS/i,
	)?.[1];
	const range = summary.match(
		/Loudness range:\s*\r?\n\s*LRA:\s*([+-]?(?:\d+(?:\.\d+)?|inf|nan))\s*LU/i,
	)?.[1];
	const peak = summary.match(
		/True peak:\s*\r?\n\s*Peak:\s*([+-]?(?:\d+(?:\.\d+)?|inf|nan))\s*dBFS/i,
	)?.[1];
	if (!integrated || !range || !peak)
		throw new Error("Audio quality ebur128 summary incomplete");
	return {
		lufs: parseFfmpegNumber(integrated),
		truePeak: parseFfmpegNumber(peak),
		lra: parseFfmpegNumber(range),
	};
}

function shouldUseEbur128(duration: number): boolean {
	return Number.isFinite(duration) && duration >= EBUR128_MIN_DURATION_SECONDS;
}

async function measureAudioStream(
	path: string,
	stream: ProbedStream,
	signal: AbortSignal,
	options: { useEbur128: boolean; strictDecode?: boolean },
): Promise<AudioQualityMeasurements> {
	const filter = options.useEbur128
		? "astats=measure_perchannel=none:measure_overall=Number_of_samples,ebur128=peak=true:dualmono=true:framelog=quiet"
		: "astats=measure_perchannel=none:measure_overall=Number_of_samples,loudnorm=I=-16:TP=-2:LRA=11:dual_mono=true:print_format=json";
	const result = await run(
		[
			"ffmpeg",
			"-hide_banner",
			"-nostdin",
			"-nostats",
			...(options.strictDecode ? ["-xerror"] : []),
			"-filter_threads",
			"1",
			"-threads",
			"1",
			...localInputOptions,
			"-i",
			path,
			"-map",
			"0:a:0",
			"-af",
			filter,
			"-f",
			"null",
			"-",
		],
		signal,
	);
	let lufs: number;
	let truePeak: number;
	let lra: number;
	if (options.useEbur128) {
		({ lufs, truePeak, lra } = parseEbur128Summary(result.stderr));
	} else {
		const start = result.stderr.lastIndexOf("{");
		const end = result.stderr.lastIndexOf("}");
		const values = loudnessSchema.parse(
			JSON.parse(result.stderr.slice(start, end + 1)),
		);
		lufs = Number(values.input_i);
		truePeak = Number(values.input_tp);
		lra = Number(values.input_lra);
	}
	return {
		lufs,
		truePeak,
		lra,
		duration: Number(stream.duration),
		channels: stream.channels ?? 0,
		sampleRate: Number(stream.sample_rate),
		sampleCount: parseSampleCount(result.stderr),
	};
}

async function probeAndMeasureAudio(
	path: string,
	signal: AbortSignal,
	options: { useEbur128?: boolean; strictDecode?: boolean } = {},
) {
	const streams = await probe(path, signal);
	const audio = streams.filter((stream) => stream.codec_type === "audio");
	const stream = audio[0];
	if (audio.length !== 1 || !stream)
		throw new Error("Audio quality requires exactly one audio stream");
	const useEbur128 =
		options.useEbur128 ?? shouldUseEbur128(Number(stream.duration));
	const measurements = await measureAudioStream(path, stream, signal, {
		useEbur128,
		strictDecode: options.strictDecode,
	});
	return { streams, audioStream: stream, measurements };
}

export async function measureAudioQuality(
	path: string,
	signal: AbortSignal,
	options: { strictDecode?: boolean } = {},
): Promise<AudioQualityMeasurements> {
	const { measurements } = await probeAndMeasureAudio(path, signal, options);
	return measurements;
}

export type AudioQualityResult =
	| { status: "unchanged"; reason: string }
	| {
			status: "shadow-candidate";
			path: string;
			sourceSha256: string;
			outputSha256: string;
			input: AudioQualityMeasurements;
			output: AudioQualityMeasurements;
			profile: AudioQualityProfile;
			version: "audio-quality-v3";
			peakCorrectionDb: number;
			validationFailures: string[];
			elapsedMs: number;
			cleanup: () => Promise<void>;
	  };

export async function createAudioQualityCandidate(
	sourcePath: string,
	options: {
		mode: "off" | "shadow";
		profile: AudioQualityProfile;
		speechOnlyConfirmed?: boolean;
		abortSignal?: AbortSignal;
		timeoutMs?: number;
		maxDurationSeconds?: number;
	},
): Promise<AudioQualityResult> {
	if (options.mode !== "shadow")
		return { status: "unchanged", reason: "disabled" };
	if (!isAbsolute(sourcePath))
		throw new Error("Audio quality requires an absolute local source path");
	const controller = new AbortController();
	const timer = setTimeout(
		() => controller.abort(new Error("Audio quality timed out")),
		Math.min(30 * 60_000, Math.max(1, options.timeoutMs ?? 10 * 60_000)),
	);
	const signal = options.abortSignal
		? AbortSignal.any([controller.signal, options.abortSignal])
		: controller.signal;
	const started = performance.now();
	let directory: string | undefined;
	try {
		const initialStat = await statRegularFile(sourcePath, signal);
		const streams = await probe(sourcePath, signal);
		const audioStreams = streams.filter((s) => s.codec_type === "audio");
		const videoStreams = streams.filter((s) => s.codec_type === "video");
		const audioStream = audioStreams[0];
		if (
			audioStreams.length !== 1 ||
			!audioStream ||
			videoStreams.length > 1 ||
			streams.some((s) => !["audio", "video"].includes(s.codec_type))
		)
			return { status: "unchanged", reason: "unsupported-streams" };
		if (audioStream.codec_name !== "aac")
			return { status: "unchanged", reason: "unsupported-audio-codec" };
		const maxDurationSeconds = options.maxDurationSeconds ?? 3600;
		const sourceDuration = Number(audioStream.duration);
		if (sourceDuration > maxDurationSeconds)
			return { status: "unchanged", reason: "duration" };
		const useEbur128 = shouldUseEbur128(sourceDuration);
		const input = await measureAudioStream(sourcePath, audioStream, signal, {
			useEbur128,
		});
		if (input.duration > maxDurationSeconds)
			return { status: "unchanged", reason: "duration" };
		const plan = planAudioQuality(input, options);
		if (plan.kind === "skip")
			return { status: "unchanged", reason: plan.reason };
		const videoDuration = Number(videoStreams[0]?.duration);
		const sourceStart = Number(audioStream.start_time);
		if (!Number.isFinite(sourceStart))
			return { status: "unchanged", reason: "unknown-source-start" };
		if (sourceStart !== 0)
			return { status: "unchanged", reason: "source-start-offset" };
		if (
			videoStreams.length &&
			(!Number.isFinite(videoDuration) || videoDuration <= 0)
		)
			return { status: "unchanged", reason: "unknown-video-duration" };
		if (videoDuration > maxDurationSeconds)
			return { status: "unchanged", reason: "duration" };
		// Capture tracks can stop independently; level correction preserves each original timeline.
		if (
			options.profile === "voice" &&
			videoStreams.length &&
			Math.abs(videoDuration - input.duration) > 0.1
		)
			return { status: "unchanged", reason: "source-duration-mismatch" };
		const [sourceContinuous, sourceSha256] = await allWithAbort(signal, [
			(linkedSignal) =>
				hasContinuousAudioTimeline(
					sourcePath,
					input,
					sourceStart,
					linkedSignal,
				),
			(linkedSignal) => fingerprint(sourcePath, linkedSignal, initialStat),
		]);
		if (!sourceContinuous)
			return { status: "unchanged", reason: "source-timeline-discontinuous" };
		await ensureTempDir();
		directory = await mkdtemp(join(getTempDir(), "audio-quality-"));
		let path = join(directory, "candidate.mp4");
		const renderArgs = [
			"ffmpeg",
			"-hide_banner",
			"-nostdin",
			"-nostats",
			"-v",
			"error",
			"-n",
			"-copyts",
			"-threads",
			"1",
			...localInputOptions,
			"-i",
			sourcePath,
			"-map",
			"0",
			"-map_metadata",
			"0",
			"-map_chapters",
			"0",
			"-c:v",
			"copy",
			"-af",
			`${plan.filter},aresample=${input.sampleRate},atrim=end_sample=${input.sampleCount},asettb=1/${input.sampleRate},asetpts=N`,
			"-filter_threads",
			"1",
			"-c:a",
			"aac",
			"-b:a",
			input.channels === 1 ? "192k" : "256k",
			"-ar",
			String(input.sampleRate),
			"-threads",
			"1",
			"-avoid_negative_ts",
			"disabled",
			"-movflags",
			"+faststart",
			path,
		];
		await run(renderArgs, signal);
		let measuredOutput = await probeAndMeasureAudio(path, signal, {
			useEbur128,
			strictDecode: true,
		});
		let peakCorrectionDb = 0;
		if (
			Number.isFinite(measuredOutput.measurements.truePeak) &&
			measuredOutput.measurements.truePeak > -1
		) {
			const correction = -2 - measuredOutput.measurements.truePeak;
			if (correction >= -6) {
				peakCorrectionDb = correction;
				path = join(directory, "candidate-limited.mp4");
				const args = [...renderArgs];
				const filterIndex = args.indexOf("-af") + 1;
				args[filterIndex] += `,volume=${correction.toFixed(6)}dB`;
				args[args.length - 1] = path;
				await run(args, signal);
				measuredOutput = await probeAndMeasureAudio(path, signal, {
					useEbur128,
					strictDecode: true,
				});
			}
		}
		const output = measuredOutput.measurements;
		const validationFailures = validateAudioQualityMeasurements(
			input,
			output,
			plan.profile,
		);
		const inputStart = Number(audioStream.start_time);
		const outputStart = Number(measuredOutput.audioStream.start_time);
		if (
			!Number.isFinite(inputStart) ||
			!Number.isFinite(outputStart) ||
			Math.abs(inputStart - outputStart) > 1 / input.sampleRate
		)
			validationFailures.push("audio-start-changed");
		const [outputContinuous, , finalSourceSha256, outputSha256] =
			await allWithAbort(signal, [
				(linkedSignal) =>
					hasContinuousAudioTimeline(path, output, outputStart, linkedSignal),
				(linkedSignal) =>
					videoStreams.length
						? proveRecordingPackets(sourcePath, null, path, linkedSignal)
						: Promise.resolve(),
				(linkedSignal) => fingerprint(sourcePath, linkedSignal),
				(linkedSignal) => fingerprint(path, linkedSignal),
			]);
		if (!outputContinuous)
			validationFailures.push("output-timeline-discontinuous");
		if (finalSourceSha256 !== sourceSha256)
			throw new Error("Audio quality source changed during processing");
		const retainedDirectory = directory;
		directory = undefined;
		return {
			status: "shadow-candidate",
			path,
			sourceSha256,
			outputSha256,
			input,
			output,
			profile: plan.profile,
			version: plan.version,
			peakCorrectionDb,
			validationFailures,
			elapsedMs: performance.now() - started,
			cleanup: () => rm(retainedDirectory, { recursive: true, force: true }),
		};
	} finally {
		clearTimeout(timer);
		if (directory) await rm(directory, { recursive: true, force: true });
	}
}
