import { readFile, writeFile } from "node:fs/promises";
import { file } from "bun";
import { type EncodeStallWindows, watchEncodeProgress } from "./encode-stall";
import { collectFfmpegErrorLine, FfmpegExitError } from "./ffmpeg-errors";
import type { VideoMetadata } from "./job-manager";
import { redactLogText } from "./log-redaction";
import { spawn } from "./media-spawn";
import {
	buildNvencEncodeArgs,
	logNvencFallback,
	type NvencOptions,
	nvencFallbackReason,
	nvencOptionsFromEnv,
	recordNvencAttempt,
} from "./nvenc-encoder";
import { registerSubprocess, terminateProcess } from "./subprocess";
import { createTempFile, type TempFileHandle } from "./temp-files";

export type EditRange = {
	start: number;
	end: number;
};

type SeekableEditRange = EditRange & { seek?: number };

type ProgressCallback = (progress: number, message: string) => void;

type RenderEditedVideoInput = {
	inputPath: string;
	keepRanges: EditRange[];
	metadata: VideoMetadata;
	onProgress?: ProgressCallback;
	abortSignal?: AbortSignal;
};

const MIN_RANGE_DURATION = 0.05;
const RANGE_MERGE_EPSILON = 0.001;
const DEFAULT_TIMEOUT_MS = 10 * 60 * 1000;
const MAX_TIMEOUT_MS = 60 * 60 * 1000;
const DEFAULT_OUTPUT_FPS = 30;
const MAX_TRANSCODE_RANGES_PER_BATCH = 4;
const EDIT_CRF = 18;

function roundTime(value: number) {
	return Math.round(value * 1000) / 1000;
}

function getRangeDuration(range: EditRange) {
	return Math.max(0, range.end - range.start);
}

function getTotalRangeDuration(ranges: EditRange[]) {
	return ranges.reduce((total, range) => total + getRangeDuration(range), 0);
}

export function getTimeoutMs(ranges: EditRange[]) {
	const durationMs = getTotalRangeDuration(ranges) * 20_000;
	return Math.min(MAX_TIMEOUT_MS, Math.max(DEFAULT_TIMEOUT_MS, durationMs));
}

export function normalizeEditRanges(
	ranges: EditRange[],
	sourceDuration: number,
) {
	const duration =
		Number.isFinite(sourceDuration) && sourceDuration > 0
			? roundTime(sourceDuration)
			: 0;

	const sortedRanges = ranges
		.map((range) => {
			const start = Number.isFinite(range.start) ? range.start : 0;
			const end = Number.isFinite(range.end) ? range.end : 0;
			return {
				start: roundTime(Math.min(Math.max(0, start), duration)),
				end: roundTime(Math.min(Math.max(0, end), duration)),
			};
		})
		.filter((range) => roundTime(range.end - range.start) >= MIN_RANGE_DURATION)
		.sort((a, b) => a.start - b.start || a.end - b.end);

	const mergedRanges: EditRange[] = [];
	for (const range of sortedRanges) {
		const previous = mergedRanges.at(-1);
		if (previous && range.start <= previous.end + RANGE_MERGE_EPSILON) {
			previous.end = Math.max(previous.end, range.end);
			continue;
		}
		mergedRanges.push({ ...range });
	}

	return mergedRanges;
}

function formatTime(value: number) {
	return roundTime(value).toFixed(3);
}

function getFrameCount(range: EditRange, fps: number) {
	const milliseconds = Math.round(getRangeDuration(range) * 1000);
	return Math.max(1, Math.round((milliseconds * fps) / 1000));
}

function getOutputFps(fps: number | undefined) {
	return Number.isFinite(fps) && fps && fps > 0
		? Math.min(120, Math.max(1, Math.round(fps * 100) / 100))
		: DEFAULT_OUTPUT_FPS;
}

export function buildStreamCopySegmentArgs(
	inputPath: string,
	range: EditRange,
	outputPath: string,
) {
	return [
		"ffmpeg",
		"-hide_banner",
		"-y",
		"-ss",
		formatTime(range.start),
		"-i",
		inputPath,
		"-t",
		formatTime(getRangeDuration(range)),
		"-map",
		"0",
		"-c",
		"copy",
		"-avoid_negative_ts",
		"make_zero",
		outputPath,
	];
}

export function buildTranscodeSegmentArgs(
	inputPath: string,
	range: EditRange,
	outputPath: string,
	hasAudio: boolean,
	fps = DEFAULT_OUTPUT_FPS,
) {
	const videoFilter = `fps=${getOutputFps(fps)},trim=start=${formatTime(range.start)}:end=${formatTime(range.end)},setpts=PTS-STARTPTS`;
	const filterComplex = hasAudio
		? `[0:v:0]${videoFilter}[v];[0:a:0]atrim=start=${formatTime(range.start)}:end=${formatTime(range.end)},asetpts=PTS-STARTPTS[a]`
		: `[0:v:0]${videoFilter}[v]`;

	return [
		"ffmpeg",
		"-hide_banner",
		"-y",
		"-i",
		inputPath,
		"-filter_complex",
		filterComplex,
		"-map",
		"[v]",
		"-c:v",
		"libx264",
		"-preset",
		"fast",
		"-crf",
		"18",
		"-pix_fmt",
		"yuv420p",
		...(hasAudio ? ["-map", "[a]", "-c:a", "aac", "-b:a", "160k"] : ["-an"]),
		"-movflags",
		"+faststart",
		outputPath,
	];
}

export function buildTranscodeEditArgs(
	inputPath: string,
	ranges: SeekableEditRange[],
	outputPath: string,
	hasAudio: boolean,
	fps = DEFAULT_OUTPUT_FPS,
	nvenc: NvencOptions | null = null,
) {
	if (ranges.length === 0 || ranges.length > MAX_TRANSCODE_RANGES_PER_BATCH) {
		throw new Error(
			`Transcode batches must contain 1-${MAX_TRANSCODE_RANGES_PER_BATCH} ranges`,
		);
	}

	const outputFps = getOutputFps(fps);
	// Exact seeking drops the picture already on screen at the cut, so a range
	// that starts on a still screen would jump ahead of its sound to the next one.
	// Decoding from the keyframe before the cut lets fps hold that picture.
	const filters = ranges.flatMap((range, index) => {
		const duration = formatTime(getRangeDuration(range));
		const videoFilter = `[${index}:v:0]fps=${outputFps}:start_time=0,trim=end_frame=${getFrameCount(range, outputFps)}[v${index}]`;
		if (!hasAudio) return [videoFilter];
		return [
			videoFilter,
			`[${index}:a:0]atrim=start=0:end=${duration},aresample=async=1:first_pts=0[a${index}]`,
		];
	});
	const inputs = ranges
		.map((_, index) => `[v${index}]${hasAudio ? `[a${index}]` : ""}`)
		.join("");
	const concat = `${inputs}concat=n=${ranges.length}:v=1:a=${hasAudio ? 1 : 0}[v]${hasAudio ? "[a]" : ""}`;

	return [
		"ffmpeg",
		"-hide_banner",
		"-y",
		...ranges.flatMap(({ start, seek = start }) => [
			"-noaccurate_seek",
			"-ss",
			formatTime(seek),
			"-itsoffset",
			formatTime(seek - start),
			"-i",
			inputPath,
		]),
		"-filter_complex",
		[...filters, concat].join(";"),
		"-map",
		"[v]",
		...(nvenc
			? buildNvencEncodeArgs(nvenc, EDIT_CRF)
			: ["-c:v", "libx264", "-preset", "fast", "-crf", String(EDIT_CRF)]),
		"-pix_fmt",
		"yuv420p",
		"-enc_time_base:v",
		`1/${outputFps}`,
		...(hasAudio ? ["-map", "[a]", "-c:a", "aac", "-b:a", "160k"] : ["-an"]),
		"-movflags",
		"+faststart",
		outputPath,
	];
}

function buildConcatArgs(listPath: string, outputPath: string) {
	return [
		"ffmpeg",
		"-hide_banner",
		"-y",
		"-f",
		"concat",
		"-safe",
		"0",
		"-i",
		listPath,
		"-map",
		"0",
		"-c",
		"copy",
		"-movflags",
		"+faststart",
		outputPath,
	];
}

async function drainStream(stream: ReadableStream<Uint8Array> | null) {
	if (!stream) return;
	const reader = stream.getReader();
	try {
		while (true) {
			const { done } = await reader.read();
			if (done) break;
		}
	} finally {
		reader.releaseLock();
	}
}

export const STDERR_TAIL_BYTES = 64 * 1024;

// FFmpeg writes progress and warnings to stderr for as long as it runs, and a
// damaged input can make it write a line per packet. Only the end is ever
// used, so the stream is read to its end and at most the last maxBytes are
// kept.
export async function readStreamTail(
	stream: ReadableStream<Uint8Array> | null,
	onText?: (text: string) => void,
	maxBytes: number = STDERR_TAIL_BYTES,
) {
	if (!stream) return "";
	const reader = stream.getReader();
	const chunks: Uint8Array[] = [];
	let heldBytes = 0;
	const live = new TextDecoder();
	try {
		while (true) {
			const { done, value } = await reader.read();
			if (done) break;
			onText?.(live.decode(value, { stream: true }));
			chunks.push(
				value.length > maxBytes ? value.slice(value.length - maxBytes) : value,
			);
			heldBytes += Math.min(value.length, maxBytes);
			while (heldBytes > maxBytes) {
				const oldest = chunks[0];
				if (!oldest) break;
				const excess = heldBytes - maxBytes;
				if (oldest.length <= excess) {
					chunks.shift();
					heldBytes -= oldest.length;
				} else {
					chunks[0] = oldest.slice(excess);
					heldBytes -= excess;
				}
			}
		}
	} finally {
		reader.releaseLock();
	}

	const held = new Uint8Array(heldBytes);
	let offset = 0;
	for (const chunk of chunks) {
		held.set(chunk, offset);
		offset += chunk.length;
	}
	return new TextDecoder().decode(held);
}

const MAX_PENDING_LINE_LENGTH = 4096;

// Hands complete lines to a listener as text arrives in pieces. A line that
// never ends is cut off rather than held.
export function lineReader(onLine: (line: string) => void) {
	let pending = "";
	return {
		push(text: string) {
			const parts = (pending + text).split(/\r\n|\r|\n/);
			pending = (parts.pop() ?? "").slice(0, MAX_PENDING_LINE_LENGTH);
			for (const line of parts) onLine(line);
		},
		end() {
			if (pending) onLine(pending);
			pending = "";
		},
	};
}

async function withTimeout<T>(
	promise: Promise<T>,
	timeoutMs: number,
	cleanup: () => Promise<void>,
) {
	let timeoutId: ReturnType<typeof setTimeout> | undefined;
	let cleanupPromise: Promise<void> | undefined;
	const timeoutPromise = new Promise<never>((_, reject) => {
		timeoutId = setTimeout(() => {
			cleanupPromise = cleanup();
			reject(new Error(`Operation timed out after ${timeoutMs}ms`));
		}, timeoutMs);
	});

	try {
		const result = await Promise.race([promise, timeoutPromise]);
		if (timeoutId) clearTimeout(timeoutId);
		return result;
	} catch (error) {
		if (cleanupPromise) {
			await cleanupPromise;
		}
		if (timeoutId) clearTimeout(timeoutId);
		throw error;
	}
}

export async function runFfmpegCommand(
	args: string[],
	timeoutMs: number,
	abortSignal?: AbortSignal,
	stallWindows?: EncodeStallWindows,
) {
	abortSignal?.throwIfAborted();

	const proc = registerSubprocess(
		spawn({
			cmd: args,
			stdout: "pipe",
			stderr: "pipe",
		}),
	);

	let abortCleanup: (() => void) | undefined;
	if (abortSignal) {
		abortCleanup = () => {
			void terminateProcess(proc);
		};
		abortSignal.addEventListener("abort", abortCleanup, { once: true });
	}

	const progressWatch = watchEncodeProgress(args.at(-1) ?? "", stallWindows);
	let stallError: unknown;
	progressWatch.stalled.catch((error: unknown) => {
		stallError = error;
		void terminateProcess(proc);
	});

	try {
		await withTimeout(
			(async () => {
				// The first error lines can come long before the exit, with more
				// output than is kept after them, so they are picked out as
				// they arrive.
				const errorLines: string[] = [];
				const lines = lineReader((line) =>
					collectFfmpegErrorLine(errorLines, line),
				);
				const [stderrText, exitCode] = await Promise.all([
					readStreamTail(proc.stderr as ReadableStream<Uint8Array>, (text) => {
						progressWatch.observe(text);
						lines.push(text);
					}),
					drainStream(proc.stdout as ReadableStream<Uint8Array>).then(
						() => proc.exited,
					),
				]);

				lines.end();
				if (exitCode !== 0) {
					throw new FfmpegExitError(
						`FFmpeg exited with code ${exitCode}. Last stderr: ${redactLogText(stderrText.slice(-2000))}`,
						errorLines,
					);
				}
			})(),
			timeoutMs,
			() => terminateProcess(proc),
		);
	} catch (error) {
		throw stallError ?? error;
	} finally {
		progressWatch.stop();
		if (abortCleanup) {
			abortSignal?.removeEventListener("abort", abortCleanup);
		}
		await terminateProcess(proc);
	}
}

async function readFirstPacketTimes(
	inputPath: string,
	seek: number,
	timeoutMs: number,
	abortSignal?: AbortSignal,
) {
	const packetFile = await createTempFile(".txt");
	try {
		await runFfmpegCommand(
			[
				"ffmpeg",
				"-hide_banner",
				"-y",
				"-noaccurate_seek",
				"-ss",
				formatTime(seek),
				"-i",
				inputPath,
				"-map",
				"0:v:0",
				"-c",
				"copy",
				"-frames:v",
				"1",
				"-f",
				"framecrc",
				packetFile.path,
			],
			timeoutMs,
			abortSignal,
		);
		const packets = await readFile(packetFile.path, "utf8");
		const timeBase = packets.match(/^#tb 0: (\d+)\/(\d+)/m);
		const packet = packets.match(/^0,\s*(-?\d+),\s*(-?\d+)/m);
		if (!timeBase || !packet) return null;
		const secondsPerTick = Number(timeBase[1]) / Number(timeBase[2]);
		return {
			decodedAt: seek + Number(packet[1]) * secondsPerTick,
			shownAt: seek + Number(packet[2]) * secondsPerTick,
		};
	} finally {
		await packetFile.cleanup();
	}
}

// MP4 seeks by decode time. With reordered frames it can stop at a keyframe that
// is decoded before the cut but shown after it, so step back until the first
// picture is one that is already on screen at the cut.
async function findSeekPoint(
	inputPath: string,
	start: number,
	readRemainingTimeoutMs: () => number,
	abortSignal?: AbortSignal,
) {
	let seek = start;
	while (seek > 0) {
		const packet = await readFirstPacketTimes(
			inputPath,
			seek,
			readRemainingTimeoutMs(),
			abortSignal,
		);
		if (!packet || packet.shownAt <= start) return seek;
		const earlier = roundTime(Math.max(0, packet.decodedAt - 0.001));
		if (earlier >= seek) return seek;
		seek = earlier;
	}
	return seek;
}

function concatFileLine(path: string) {
	return `file '${path.replaceAll("'", "'\\''")}'`;
}

async function concatSegments(
	segmentFiles: TempFileHandle[],
	timeoutMs: number,
	abortSignal?: AbortSignal,
) {
	const concatList = await createTempFile(".txt");
	const outputFile = await createTempFile(".mp4");

	try {
		await writeFile(
			concatList.path,
			`${segmentFiles.map((segment) => concatFileLine(segment.path)).join("\n")}\n`,
		);
		await runFfmpegCommand(
			buildConcatArgs(concatList.path, outputFile.path),
			timeoutMs,
			abortSignal,
		);

		const outputSize = await file(outputFile.path).size;
		if (outputSize === 0) {
			throw new Error("FFmpeg produced empty edited output");
		}

		return outputFile;
	} catch (error) {
		await outputFile.cleanup();
		throw error;
	} finally {
		await concatList.cleanup();
	}
}

function createTranscodeBatches(ranges: EditRange[]) {
	const batches: EditRange[][] = [];
	for (
		let index = 0;
		index < ranges.length;
		index += MAX_TRANSCODE_RANGES_PER_BATCH
	) {
		batches.push(ranges.slice(index, index + MAX_TRANSCODE_RANGES_PER_BATCH));
	}
	return batches;
}

function getRemainingTimeoutMs(startedAt: number, timeoutMs: number) {
	const remainingMs = Math.ceil(timeoutMs - (performance.now() - startedAt));
	if (remainingMs <= 0) {
		throw new Error(`Operation timed out after ${timeoutMs}ms`);
	}
	return remainingMs;
}

async function renderTranscodedEdit(
	inputPath: string,
	keepRanges: EditRange[],
	hasAudio: boolean,
	fps: number | undefined,
	timeoutMs: number,
	nvenc: NvencOptions | null,
	onProgress?: ProgressCallback,
	abortSignal?: AbortSignal,
) {
	const batches = createTranscodeBatches(keepRanges);
	const batchFiles: TempFileHandle[] = [];
	const startedAt = performance.now();

	try {
		onProgress?.(5, "Preparing edit...");
		for (const [index, batch] of batches.entries()) {
			const ranges = await Promise.all(
				batch.map(async (range) => ({
					...range,
					seek: await findSeekPoint(
						inputPath,
						range.start,
						() => getRemainingTimeoutMs(startedAt, timeoutMs),
						abortSignal,
					),
				})),
			);
			const batchFile = await createTempFile(".mp4");
			batchFiles.push(batchFile);
			await runFfmpegCommand(
				buildTranscodeEditArgs(
					inputPath,
					ranges,
					batchFile.path,
					hasAudio,
					fps,
					nvenc,
				),
				getRemainingTimeoutMs(startedAt, timeoutMs),
				abortSignal,
			);
			onProgress?.(
				5 + ((index + 1) / batches.length) * 65,
				"Preparing edit...",
			);
		}

		if (batchFiles.length === 1) {
			const outputFile = batchFiles[0];
			if (!outputFile || (await file(outputFile.path).size) === 0) {
				throw new Error("FFmpeg produced empty edited output");
			}
			batchFiles.length = 0;
			onProgress?.(75, "Edit prepared");
			return outputFile;
		}

		const outputFile = await concatSegments(
			batchFiles,
			getRemainingTimeoutMs(startedAt, timeoutMs),
			abortSignal,
		);
		onProgress?.(75, "Edit prepared");
		return outputFile;
	} finally {
		await Promise.all(batchFiles.map((batchFile) => batchFile.cleanup()));
	}
}

export async function renderEditedVideo({
	inputPath,
	keepRanges,
	metadata,
	onProgress,
	abortSignal,
}: RenderEditedVideoInput) {
	const normalizedRanges = normalizeEditRanges(keepRanges, metadata.duration);
	if (normalizedRanges.length === 0) {
		throw new Error("Edit must keep at least one range");
	}

	const timeoutMs = getTimeoutMs(normalizedRanges);
	const render = (nvenc: NvencOptions | null) =>
		renderTranscodedEdit(
			inputPath,
			normalizedRanges,
			Boolean(metadata.audioCodec),
			metadata.fps,
			timeoutMs,
			nvenc,
			onProgress,
			abortSignal,
		);

	const nvenc = nvencOptionsFromEnv();
	if (nvenc) {
		try {
			const outputFile = await render(nvenc);
			recordNvencAttempt("edit");
			return outputFile;
		} catch (error) {
			const reason = nvencFallbackReason(error, abortSignal?.aborted ?? false);
			if (reason === null) throw error;
			recordNvencAttempt("edit", reason);
			logNvencFallback({
				job: "edit",
				sourceCodec: metadata.videoCodec,
				gpuDecode: false,
				reason,
			});
		}
	}

	return await render(null);
}
