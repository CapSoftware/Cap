import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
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
import { digestUploadFile } from "./upload-digest";

const streamSchema = z.object({
	codec_type: z.string(),
	codec_name: z.string(),
	channels: z.number().int().optional(),
	sample_rate: z.string().optional(),
	duration: z.string().optional(),
	start_time: z.string().optional(),
	time_base: z.string().optional(),
});
type ProbedStream = z.infer<typeof streamSchema>;
const probeSchema = z.object({ streams: z.array(streamSchema) });
const loudnessSchema = z.object({
	input_i: z.string(),
	input_tp: z.string(),
	input_lra: z.string(),
});

export interface FileStatIdentity {
	dev: bigint;
	ino: bigint;
	size: bigint;
	mtimeNs: bigint;
	ctimeNs: bigint;
	isFile(): boolean;
}

interface AudioTimelineStats {
	frameCount: number;
	totalSamples: number;
	minDelta: number;
	maxDelta: number;
	observedRate: number | null;
	ptsInvalid: boolean;
	samplesInvalid: boolean;
}

const MAX_STDERR_BYTES = 128 * 1024;
const MAX_STDERR_LINE_CHARS = 16 * 1024;
const MAX_AUDIO_FRAMES = 2_000_000;
const SHA256_HEX = /^[a-f0-9]{64}$/;

const localInputOptions = [
	"-protocol_whitelist",
	"file",
	"-format_whitelist",
	"mov,matroska,webm,avi,wav,mp3,flac,ogg,aac",
];

function sameFileStat(a: FileStatIdentity, b: FileStatIdentity): boolean {
	return (
		a.isFile() &&
		b.isFile() &&
		a.dev === b.dev &&
		a.ino === b.ino &&
		a.size === b.size &&
		a.mtimeNs === b.mtimeNs &&
		a.ctimeNs === b.ctimeNs
	);
}

async function assertSameFileStat(
	path: string,
	expected: FileStatIdentity,
	message: string,
): Promise<void> {
	const current = await lstat(path, { bigint: true });
	if (!sameFileStat(expected, current)) throw new Error(message);
}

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

function extractField(
	line: string,
	token: string,
	from: number,
): string | null {
	const index = line.indexOf(token, from);
	if (index === -1) return null;
	const start = index + token.length;
	const end = line.indexOf(" ", start);
	const value = end === -1 ? line.slice(start) : line.slice(start, end);
	return value.length > 0 ? value : null;
}

async function readMeasureStderr(
	stream: ReadableStream<Uint8Array>,
): Promise<{ stderr: string; timeline: AudioTimelineStats }> {
	const reader = stream.getReader();
	const decoder = new TextDecoder();
	const retained: string[] = [];
	let retainedBytes = 0;
	let pending = "";
	let exceeded = false;
	const timeline: AudioTimelineStats = {
		frameCount: 0,
		totalSamples: 0,
		minDelta: Number.POSITIVE_INFINITY,
		maxDelta: Number.NEGATIVE_INFINITY,
		observedRate: null,
		ptsInvalid: false,
		samplesInvalid: false,
	};
	const consumeLine = (raw: string) => {
		const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
		if (line.startsWith("[Parsed_ashowinfo_")) {
			const bodyStart = line.indexOf("] ");
			if (bodyStart !== -1 && line.startsWith("n:", bodyStart + 2)) {
				const searchFrom = bodyStart + 2;
				const nbSamplesStr = extractField(line, " nb_samples:", searchFrom);
				const count = nbSamplesStr !== null ? Number(nbSamplesStr) : Number.NaN;
				if (!Number.isSafeInteger(count) || count <= 0) {
					timeline.samplesInvalid = true;
					timeline.ptsInvalid = true;
				} else {
					const ptsStr = extractField(line, " pts:", searchFrom);
					const rateStr = extractField(line, " rate:", searchFrom);
					const pts = ptsStr !== null ? Number(ptsStr) : Number.NaN;
					const rate = rateStr !== null ? Number(rateStr) : Number.NaN;
					if (!Number.isSafeInteger(rate) || rate <= 0) {
						timeline.ptsInvalid = true;
					} else if (timeline.observedRate === null) {
						timeline.observedRate = rate;
					} else if (timeline.observedRate !== rate) {
						timeline.ptsInvalid = true;
					}
					if (!Number.isSafeInteger(pts)) {
						timeline.ptsInvalid = true;
					} else {
						const delta = pts - timeline.totalSamples;
						if (delta < timeline.minDelta) timeline.minDelta = delta;
						if (delta > timeline.maxDelta) timeline.maxDelta = delta;
					}
					timeline.totalSamples += count;
				}
				timeline.frameCount++;
				if (timeline.frameCount > MAX_AUDIO_FRAMES) exceeded = true;
			}
			return;
		}
		retainedBytes += Buffer.byteLength(line) + 1;
		if (retainedBytes > MAX_STDERR_BYTES) exceeded = true;
		else retained.push(line);
	};
	try {
		for (;;) {
			const { value, done } = await reader.read();
			if (done) break;
			if (exceeded) continue;
			pending += decoder.decode(value, { stream: true });
			let lineStart = 0;
			let newline = pending.indexOf("\n", lineStart);
			while (newline !== -1) {
				if (newline - lineStart > MAX_STDERR_LINE_CHARS) {
					exceeded = true;
					break;
				}
				consumeLine(pending.slice(lineStart, newline));
				if (exceeded) break;
				lineStart = newline + 1;
				newline = pending.indexOf("\n", lineStart);
			}
			if (exceeded) {
				pending = "";
				continue;
			}
			if (lineStart > 0) pending = pending.slice(lineStart);
			if (pending.length > MAX_STDERR_LINE_CHARS) {
				exceeded = true;
				pending = "";
			}
		}
		if (!exceeded) {
			pending += decoder.decode();
			if (pending.length > MAX_STDERR_LINE_CHARS) exceeded = true;
			else if (pending.length > 0) consumeLine(pending);
		}
	} finally {
		reader.releaseLock();
	}
	if (exceeded)
		throw new Error("Audio quality subprocess output exceeded limit");
	return { stderr: retained.join("\n"), timeline };
}

function isTimelineContinuous(
	timeline: AudioTimelineStats,
	sampleRate: number,
	sampleCount: number,
	startTime: number,
): boolean {
	if (
		timeline.ptsInvalid ||
		timeline.samplesInvalid ||
		timeline.frameCount === 0 ||
		timeline.observedRate !== sampleRate ||
		timeline.totalSamples !== sampleCount ||
		!Number.isFinite(startTime) ||
		!Number.isFinite(sampleRate) ||
		sampleRate <= 0
	)
		return false;
	const tolerance = 1 / sampleRate;
	return (
		Math.abs(timeline.minDelta / sampleRate - startTime) <= tolerance &&
		Math.abs(timeline.maxDelta / sampleRate - startTime) <= tolerance
	);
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
			readBounded(proc.stderr, MAX_STDERR_BYTES),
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

async function fingerprint(
	path: string,
	expected: FileStatIdentity,
	signal: AbortSignal,
) {
	const hash = createHash("sha256");
	for await (const chunk of createReadStream(path, {
		highWaterMark: 1024 * 1024,
		signal,
	}))
		hash.update(chunk);
	await assertSameFileStat(
		path,
		expected,
		"Audio quality source changed during hashing",
	);
	return hash.digest("hex");
}

async function digestOutputFile(path: string, signal: AbortSignal) {
	const before = await lstat(path, { bigint: true });
	if (!before.isFile())
		throw new Error("Audio quality requires a regular file");
	const digest = await digestUploadFile(path, "whole", signal);
	await assertSameFileStat(
		path,
		before,
		"Audio quality output changed during hashing",
	);
	return digest;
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
	signal.throwIfAborted();
	const proc = registerSubprocess(
		spawn({
			cmd: [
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
			stdout: "pipe",
			stderr: "pipe",
			stdin: "ignore",
		}),
	);
	const abort = () => {
		if (proc.exitCode === null) proc.kill("SIGKILL");
	};
	signal.addEventListener("abort", abort, { once: true });
	if (signal.aborted) abort();
	const tolerance = 1 / measurements.sampleRate;
	let samples = 0;
	let frameCount = 0;
	let continuous = true;
	let stdoutBytes = 0;
	let exceeded = false;
	const parseLine = (raw: string) => {
		const trimmed = raw.trim();
		if (!trimmed) return;
		const comma = trimmed.indexOf(",");
		if (
			comma <= 0 ||
			comma === trimmed.length - 1 ||
			trimmed.indexOf(",", comma + 1) !== -1
		) {
			continuous = false;
			return;
		}
		const pts = Number(trimmed.slice(0, comma));
		const count = Number(trimmed.slice(comma + 1));
		if (
			!Number.isFinite(pts) ||
			!Number.isSafeInteger(count) ||
			count <= 0 ||
			Math.abs(pts - startTime - samples / measurements.sampleRate) > tolerance
		) {
			continuous = false;
			return;
		}
		samples += count;
		frameCount++;
	};
	const readStdout = async () => {
		const reader = proc.stdout.getReader();
		const decoder = new TextDecoder();
		let pending = "";
		try {
			for (;;) {
				const { value, done } = await reader.read();
				if (done) break;
				stdoutBytes += value.byteLength;
				if (stdoutBytes > 8 * 1024 * 1024) {
					exceeded = true;
					continue;
				}
				if (!continuous) continue;
				pending += decoder.decode(value, { stream: true });
				let lineStart = 0;
				let newline = pending.indexOf("\n", lineStart);
				while (newline !== -1) {
					parseLine(pending.slice(lineStart, newline));
					if (!continuous) break;
					lineStart = newline + 1;
					newline = pending.indexOf("\n", lineStart);
				}
				pending = continuous
					? lineStart > 0
						? pending.slice(lineStart)
						: pending
					: "";
			}
			if (!exceeded && continuous) {
				pending += decoder.decode();
				if (pending.length > 0) parseLine(pending);
			}
		} finally {
			reader.releaseLock();
		}
	};
	try {
		const [, , code] = await Promise.all([
			readStdout(),
			readBounded(proc.stderr, MAX_STDERR_BYTES),
			proc.exited,
		]);
		signal.throwIfAborted();
		if (exceeded)
			throw new Error("Audio quality subprocess output exceeded limit");
		if (code !== 0) throw new Error(`Audio quality subprocess exited ${code}`);
		return continuous && frameCount > 0 && samples === measurements.sampleCount;
	} finally {
		if (proc.exitCode === null) proc.kill("SIGKILL");
		await proc.exited;
		signal.removeEventListener("abort", abort);
		unregisterSubprocess(proc);
	}
}

async function measureAudioFilter(
	path: string,
	signal: AbortSignal,
	options: { xerror?: boolean } = {},
) {
	signal.throwIfAborted();
	const proc = registerSubprocess(
		spawn({
			cmd: [
				"ffmpeg",
				"-hide_banner",
				"-nostdin",
				"-nostats",
				...(options.xerror ? ["-xerror"] : []),
				"-copyts",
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
				"ashowinfo,loudnorm=I=-16:TP=-2:LRA=11:dual_mono=true:print_format=json",
				"-c:a",
				"pcm_f64le",
				"-f",
				"null",
				"-",
			],
			stdout: "ignore",
			stderr: "pipe",
			stdin: "ignore",
		}),
	);
	const abort = () => {
		if (proc.exitCode === null) proc.kill("SIGKILL");
	};
	signal.addEventListener("abort", abort, { once: true });
	if (signal.aborted) abort();
	try {
		const [{ stderr, timeline }, code] = await Promise.all([
			readMeasureStderr(proc.stderr),
			proc.exited,
		]);
		signal.throwIfAborted();
		if (code !== 0) throw new Error(`Audio quality subprocess exited ${code}`);
		const start = stderr.lastIndexOf("{");
		const end = stderr.lastIndexOf("}");
		const values = loudnessSchema.parse(
			JSON.parse(stderr.slice(start, end + 1)),
		);
		const sampleCount =
			timeline.frameCount > 0 && !timeline.samplesInvalid
				? timeline.totalSamples
				: Number.NaN;
		return {
			lufs: Number(values.input_i),
			truePeak: Number(values.input_tp),
			lra: Number(values.input_lra),
			sampleCount,
			timeline,
		};
	} finally {
		if (proc.exitCode === null) proc.kill("SIGKILL");
		await proc.exited;
		signal.removeEventListener("abort", abort);
		unregisterSubprocess(proc);
	}
}

function buildMeasurements(
	stream: ProbedStream,
	measured: Awaited<ReturnType<typeof measureAudioFilter>>,
): AudioQualityMeasurements {
	return {
		lufs: measured.lufs,
		truePeak: measured.truePeak,
		lra: measured.lra,
		duration: Number(stream.duration),
		channels: stream.channels ?? 0,
		sampleRate: Number(stream.sample_rate),
		sampleCount: measured.sampleCount,
	};
}

async function checkStreamContinuity(
	path: string,
	stream: ProbedStream,
	measurements: AudioQualityMeasurements,
	timeline: AudioTimelineStats,
	startTime: number,
	signal: AbortSignal,
): Promise<boolean> {
	// FFmpeg's audio filter input rescales non-1/sampleRate container timebases (e.g. MKV 1/1000)
	// onto 1/sampleRate, which can mask container timestamp jitter; only reuse ashowinfo PTS when
	// the container timebase already matches 1/sampleRate.
	if (stream.time_base === `1/${measurements.sampleRate}`) {
		return isTimelineContinuous(
			timeline,
			measurements.sampleRate,
			measurements.sampleCount,
			startTime,
		);
	}
	return hasContinuousAudioTimeline(path, measurements, startTime, signal);
}

export async function measureAudioQuality(
	path: string,
	signal: AbortSignal,
): Promise<AudioQualityMeasurements> {
	const streams = await probe(path, signal);
	const audio = streams.filter((stream) => stream.codec_type === "audio");
	const stream = audio[0];
	if (audio.length !== 1 || !stream)
		throw new Error("Audio quality requires exactly one audio stream");
	const measured = await measureAudioFilter(path, signal);
	return buildMeasurements(stream, measured);
}

export type AudioQualityResult =
	| { status: "unchanged"; reason: string }
	| {
			status: "shadow-candidate";
			path: string;
			sourceSha256: string;
			outputSha256: string;
			outputContentIdentity?: string;
			input: AudioQualityMeasurements;
			output: AudioQualityMeasurements;
			profile: AudioQualityProfile;
			version: "audio-quality-v3";
			peakCorrectionDb: number;
			validationFailures: string[];
			elapsedMs: number;
			cleanup: () => Promise<void>;
	  };

function settled<T>(promise: Promise<T>): Promise<T> {
	promise.catch(() => {});
	return promise;
}

export async function createAudioQualityCandidate(
	sourcePath: string,
	options: {
		mode: "off" | "shadow";
		profile: AudioQualityProfile;
		speechOnlyConfirmed?: boolean;
		abortSignal?: AbortSignal;
		timeoutMs?: number;
		maxDurationSeconds?: number;
		verifiedSource?: {
			sha256: string;
			stat: FileStatIdentity;
		};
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
		signal.throwIfAborted();
		const sourceStat = await lstat(sourcePath, { bigint: true });
		if (!sourceStat.isFile())
			throw new Error("Audio quality requires a regular file");
		const streams = await probe(sourcePath, signal);
		const audioStreams = streams.filter((s) => s.codec_type === "audio");
		const videoStreams = streams.filter((s) => s.codec_type === "video");
		if (
			audioStreams.length !== 1 ||
			videoStreams.length > 1 ||
			streams.some((s) => !["audio", "video"].includes(s.codec_type))
		)
			return { status: "unchanged", reason: "unsupported-streams" };
		const audioStream = audioStreams[0];
		if (!audioStream || audioStream.codec_name !== "aac")
			return { status: "unchanged", reason: "unsupported-audio-codec" };
		const maxDurationSeconds = options.maxDurationSeconds ?? 3600;
		const audioDuration = Number(audioStream.duration);
		const audioChannels = audioStream.channels ?? 0;
		const audioSampleRate = Number(audioStream.sample_rate);
		if (audioDuration > maxDurationSeconds)
			return { status: "unchanged", reason: "duration" };
		if (
			!Number.isFinite(audioDuration) ||
			!Number.isFinite(audioChannels) ||
			!Number.isFinite(audioSampleRate)
		)
			return { status: "unchanged", reason: "unsafe-levels" };
		if (
			audioDuration < 3 ||
			audioDuration > 3600 ||
			![1, 2].includes(audioChannels) ||
			![44100, 48000].includes(audioSampleRate)
		)
			return { status: "unchanged", reason: "unsupported-format" };
		if (options.profile === "voice" && !options.speechOnlyConfirmed)
			return { status: "unchanged", reason: "unconfirmed-speech-only" };
		const sourceStart = Number(audioStream.start_time);
		if (!Number.isFinite(sourceStart))
			return { status: "unchanged", reason: "unknown-source-start" };
		if (sourceStart !== 0)
			return { status: "unchanged", reason: "source-start-offset" };
		const videoDuration = Number(videoStreams[0]?.duration);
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
			Math.abs(videoDuration - audioDuration) > 0.1
		)
			return { status: "unchanged", reason: "source-duration-mismatch" };

		const measuredInput = await measureAudioFilter(sourcePath, signal);
		const input = buildMeasurements(audioStream, measuredInput);
		const plan = planAudioQuality(input, options);
		if (plan.kind === "skip")
			return { status: "unchanged", reason: plan.reason };
		if (
			!(await checkStreamContinuity(
				sourcePath,
				audioStream,
				input,
				measuredInput.timeline,
				sourceStart,
				signal,
			))
		)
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

		const preverifiedSourceSha256 =
			options.verifiedSource &&
			SHA256_HEX.test(options.verifiedSource.sha256) &&
			sameFileStat(sourceStat, options.verifiedSource.stat)
				? options.verifiedSource.sha256
				: undefined;

		let sourceSha256: string;
		if (preverifiedSourceSha256) {
			await run(renderArgs, signal);
			sourceSha256 = preverifiedSourceSha256;
		} else {
			const renderAbort = new AbortController();
			const renderSignal = AbortSignal.any([signal, renderAbort.signal]);
			const renderTask = settled(run(renderArgs, renderSignal));
			const sourceHashTask = settled(
				fingerprint(sourcePath, sourceStat, renderSignal),
			);
			try {
				const [, digest] = await Promise.all([renderTask, sourceHashTask]);
				sourceSha256 = digest;
			} finally {
				renderAbort.abort();
				await Promise.allSettled([renderTask, sourceHashTask]);
			}
		}

		const inspectOutput = async (candidatePath: string) => {
			const attemptAbort = new AbortController();
			const attemptSignal = AbortSignal.any([signal, attemptAbort.signal]);
			const probeTask = settled(probe(candidatePath, attemptSignal));
			const measureTask = settled(
				measureAudioFilter(candidatePath, attemptSignal, { xerror: true }),
			);
			const digestTask = settled(
				digestOutputFile(candidatePath, attemptSignal),
			);
			const packetProofTask = videoStreams.length
				? settled(
						proveRecordingPackets(
							sourcePath,
							null,
							candidatePath,
							attemptSignal,
						),
					)
				: null;
			const abortAndSettle = async () => {
				attemptAbort.abort();
				await Promise.allSettled([
					probeTask,
					measureTask,
					digestTask,
					...(packetProofTask ? [packetProofTask] : []),
				]);
			};
			try {
				const [outputStreams, measuredOutput] = await Promise.all([
					probeTask,
					measureTask,
				]);
				const outputAudioStreams = outputStreams.filter(
					(s) => s.codec_type === "audio",
				);
				const outputAudioStream = outputAudioStreams[0];
				if (outputAudioStreams.length !== 1 || !outputAudioStream)
					throw new Error("Audio quality requires exactly one audio stream");
				const output = buildMeasurements(outputAudioStream, measuredOutput);
				return {
					output,
					outputAudioStream,
					measuredOutput,
					finish: async () => {
						try {
							if (packetProofTask) await packetProofTask;
							return await digestTask;
						} finally {
							await abortAndSettle();
						}
					},
					abort: abortAndSettle,
				};
			} catch (error) {
				await abortAndSettle();
				throw error;
			}
		};

		let inspected = await inspectOutput(path);
		let peakCorrectionDb = 0;
		if (
			Number.isFinite(inspected.output.truePeak) &&
			inspected.output.truePeak > -1
		) {
			const correction = -2 - inspected.output.truePeak;
			if (correction >= -6) {
				await inspected.abort();
				peakCorrectionDb = correction;
				path = join(directory, "candidate-limited.mp4");
				const args = [...renderArgs];
				const filterIndex = args.indexOf("-af") + 1;
				args[filterIndex] += `,volume=${correction.toFixed(6)}dB`;
				args[args.length - 1] = path;
				await run(args, signal);
				inspected = await inspectOutput(path);
			}
		}

		let outputDigest: { sha256: string; contentIdentity?: string };
		let validationFailures: string[];
		try {
			validationFailures = validateAudioQualityMeasurements(
				input,
				inspected.output,
				plan.profile,
			);
			const inputStart = Number(audioStream.start_time);
			const outputStart = Number(inspected.outputAudioStream.start_time);
			if (
				!Number.isFinite(inputStart) ||
				!Number.isFinite(outputStart) ||
				Math.abs(inputStart - outputStart) > 1 / input.sampleRate
			)
				validationFailures.push("audio-start-changed");
			if (
				!(await checkStreamContinuity(
					path,
					inspected.outputAudioStream,
					inspected.output,
					inspected.measuredOutput.timeline,
					outputStart,
					signal,
				))
			)
				validationFailures.push("output-timeline-discontinuous");
			outputDigest = await inspected.finish();
		} catch (error) {
			await inspected.abort();
			throw error;
		}

		await assertSameFileStat(
			sourcePath,
			sourceStat,
			"Audio quality source changed during processing",
		);
		const retainedDirectory = directory;
		directory = undefined;
		return {
			status: "shadow-candidate",
			path,
			sourceSha256,
			outputSha256: outputDigest.sha256,
			outputContentIdentity: outputDigest.contentIdentity,
			input,
			output: inspected.output,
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
