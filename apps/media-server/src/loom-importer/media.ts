import { stat } from "node:fs/promises";
import type { VideoMetadata } from "../lib/job-manager";
import { spawn } from "../lib/media-spawn";
import type { FfmpegHlsCapabilities } from "../lib/media-video";
import {
	registerSubprocess,
	terminateProcess,
	unregisterSubprocess,
} from "../lib/subprocess";

const STDERR_LIMIT_BYTES = 64 * 1024;

// Loom video can start well after the audio, past ffmpeg's default 5 s probe
// window. Probing stops once every stream is found, so most imports read less.
const PLAYLIST_PROBE_ARGS = [
	"-analyzeduration",
	"60000000",
	"-probesize",
	"64000000",
];

export const PLAYLIST_INPUT_ARGS = (capabilities: FfmpegHlsCapabilities) => [
	...PLAYLIST_PROBE_ARGS,
	"-protocol_whitelist",
	"file,crypto,data",
	"-allowed_extensions",
	"ALL",
	...(capabilities.allowedSegmentExtensions
		? ["-allowed_segment_extensions", "ALL"]
		: []),
	...(capabilities.extensionPicky ? ["-extension_picky", "0"] : []),
];

export async function runCommand(
	cmd: string[],
	timeoutMs: number,
	signal: AbortSignal,
): Promise<string> {
	signal.throwIfAborted();
	const proc = registerSubprocess(
		spawn({ cmd, stdin: "ignore", stdout: "pipe", stderr: "pipe" }),
	);
	const stop = () => {
		void terminateProcess(proc);
	};
	signal.addEventListener("abort", stop, { once: true });
	const timer = setTimeout(stop, timeoutMs);
	try {
		const [stdout, stderr, exitCode] = await Promise.all([
			new Response(proc.stdout).text(),
			new Response(proc.stderr).text(),
			proc.exited,
		]);
		signal.throwIfAborted();
		if (exitCode !== 0) {
			throw new Error(
				`${cmd[0]} exited with code ${exitCode}: ${stderr.slice(-STDERR_LIMIT_BYTES).trim().slice(-600)}`,
			);
		}
		return stdout;
	} finally {
		clearTimeout(timer);
		signal.removeEventListener("abort", stop);
		unregisterSubprocess(proc);
	}
}

interface ProbeStream {
	codec_type?: string;
	codec_name?: string;
	width?: number;
	height?: number;
	avg_frame_rate?: string;
	r_frame_rate?: string;
	nb_frames?: string;
	nb_read_packets?: string;
	duration?: string;
	start_time?: string;
	tags?: { DURATION?: string };
	channels?: number;
	sample_rate?: string;
	level?: number;
}

interface ProbeOutput {
	streams?: ProbeStream[];
	format?: { duration?: string; bit_rate?: string };
}

export interface SourceCodecs {
	video: string | null;
	audio: string | null;
	duration: number | null;
	// The H.264 level to write into the copied stream when the source claims a
	// level phones refuse to play. The frames are unchanged.
	h264Level: string | null;
}

// Phone-playable H.264 levels with their frame size and macroblock rate limits
// (ITU-T H.264 Table A-1).
const MOBILE_H264_LEVELS = [
	{
		value: 42,
		ffmpegValue: "4.2",
		maxFrameMbs: 8_704,
		maxMbsPerSecond: 522_240,
	},
	{
		value: 51,
		ffmpegValue: "5.1",
		maxFrameMbs: 36_864,
		maxMbsPerSecond: 983_040,
	},
	{
		value: 52,
		ffmpegValue: "5.2",
		maxFrameMbs: 36_864,
		maxMbsPerSecond: 2_073_600,
	},
];

export function mobileSafeH264LevelFor(
	stream: Pick<
		ProbeStream,
		| "codec_name"
		| "level"
		| "width"
		| "height"
		| "avg_frame_rate"
		| "r_frame_rate"
	>,
): string | null {
	if (stream.codec_name !== "h264" || !stream.level || stream.level <= 0)
		return null;
	if (!stream.width || !stream.height) return null;
	// Probes of variable-rate sources can report a timebase as a rate, so the
	// highest believable rate is used.
	const fps = Math.max(
		0,
		...[stream.avg_frame_rate, stream.r_frame_rate]
			.map(parseRate)
			.filter((rate) => rate > 0 && rate <= 240),
	);
	if (fps === 0) return null;
	const widthMbs = Math.ceil(stream.width / 16);
	const heightMbs = Math.ceil(stream.height / 16);
	const frameMbs = widthMbs * heightMbs;
	const target = MOBILE_H264_LEVELS.find(
		(level) =>
			frameMbs <= level.maxFrameMbs &&
			widthMbs ** 2 <= 8 * level.maxFrameMbs &&
			heightMbs ** 2 <= 8 * level.maxFrameMbs &&
			frameMbs * fps <= level.maxMbsPerSecond,
	);
	return target && stream.level > target.value ? target.ffmpegValue : null;
}

export async function probeCodecs(
	inputArgs: string[],
	input: string,
	signal: AbortSignal,
): Promise<SourceCodecs> {
	const output = JSON.parse(
		await runCommand(
			[
				"ffprobe",
				"-v",
				"error",
				...inputArgs,
				"-show_entries",
				"stream=codec_type,codec_name,level,width,height,avg_frame_rate,r_frame_rate:format=duration",
				"-of",
				"json",
				input,
			],
			120_000,
			signal,
		),
	) as ProbeOutput;
	const streams = output.streams ?? [];
	const duration = Number(output.format?.duration);
	const video = streams.find((stream) => stream.codec_type === "video");
	return {
		video: video?.codec_name ?? null,
		audio:
			streams.find((stream) => stream.codec_type === "audio")?.codec_name ??
			null,
		duration: Number.isFinite(duration) && duration > 0 ? duration : null,
		h264Level: video ? mobileSafeH264LevelFor(video) : null,
	};
}

function parseRate(value: string | undefined): number {
	if (!value) return 0;
	const [numerator, denominator] = value.split("/").map(Number);
	if (!numerator || !denominator) return 0;
	return numerator / denominator;
}

const PROBE_OUTPUT_TIMEOUT_MS = 10 * 60_000;
const POSITIVE_INTEGER = /^[1-9]\d*$/;

function hasPlausibleFrameCount(
	stream: ProbeStream,
	duration: number,
): boolean {
	if (!stream.nb_frames || !POSITIVE_INTEGER.test(stream.nb_frames))
		return false;
	const frames = Number(stream.nb_frames);
	if (!Number.isSafeInteger(frames) || duration <= 0) return false;
	const measured = frames / duration;
	return measured > 0 && measured <= 240;
}

export function resolveFps(
	stream: ProbeStream,
	duration: number,
): number | null {
	const round = (value: number) => Math.round(value * 100) / 100;
	const rawPackets =
		stream.nb_read_packets !== undefined && stream.nb_read_packets !== "N/A"
			? stream.nb_read_packets
			: stream.nb_frames;
	const packets = Number(rawPackets);
	if (packets > 0 && duration > 0) {
		const measured = packets / duration;
		if (measured > 0 && measured <= 240) return round(measured);
	}
	for (const rate of [stream.avg_frame_rate, stream.r_frame_rate]) {
		const value = parseRate(rate);
		if (value > 0 && value <= 240) return round(value);
	}
	return null;
}

export async function probeOutput(
	path: string,
	signal: AbortSignal,
): Promise<VideoMetadata> {
	const startedAt = performance.now();
	const output = JSON.parse(
		await runCommand(
			[
				"ffprobe",
				"-v",
				"error",
				"-show_entries",
				"format=duration,bit_rate:stream=codec_type,codec_name,width,height,avg_frame_rate,r_frame_rate,nb_frames,duration,channels,sample_rate",
				"-of",
				"json",
				path,
			],
			PROBE_OUTPUT_TIMEOUT_MS,
			signal,
		),
	) as ProbeOutput;
	const streams = output.streams ?? [];
	const video = streams.find((stream) => stream.codec_type === "video");
	const audio = streams.find((stream) => stream.codec_type === "audio");
	const duration = Number(output.format?.duration);
	if (!video?.codec_name || !video.width || !video.height)
		throw new Error("Imported Loom video has no readable video stream");
	if (!Number.isFinite(duration) || duration <= 0)
		throw new Error("Imported Loom video has no readable duration");
	const videoDuration = Number(video.duration) || duration;
	if (!hasPlausibleFrameCount(video, videoDuration)) {
		const remainingMs = Math.max(
			1,
			Math.ceil(PROBE_OUTPUT_TIMEOUT_MS - (performance.now() - startedAt)),
		);
		const counted = JSON.parse(
			await runCommand(
				[
					"ffprobe",
					"-v",
					"error",
					"-select_streams",
					"v:0",
					"-count_packets",
					"-show_entries",
					"stream=nb_read_packets",
					"-of",
					"json",
					path,
				],
				remainingMs,
				signal,
			),
		) as ProbeOutput;
		video.nb_read_packets = counted.streams?.[0]?.nb_read_packets;
	}
	const fps = resolveFps(video, videoDuration);
	if (!fps) throw new Error("Imported Loom video has no readable frame rate");
	const fileSize = (await stat(path)).size;
	return {
		duration,
		width: video.width,
		height: video.height,
		fps,
		videoCodec: video.codec_name,
		audioCodec: audio?.codec_name ?? null,
		audioChannels: audio?.channels ?? null,
		sampleRate: audio?.sample_rate ? Number(audio.sample_rate) : null,
		bitrate:
			Number(output.format?.bit_rate) || Math.round((fileSize * 8) / duration),
		fileSize,
	};
}

const parseClock = (value: string | undefined) => {
	const [hours, minutes, seconds] = (value ?? "").split(":").map(Number);
	return (hours ?? Number.NaN) * 3600 + (minutes ?? 0) * 60 + (seconds ?? 0);
};

export async function probeEnds(
	path: string,
	signal: AbortSignal,
): Promise<{ picture: number | null; sound: number | null; last: number }> {
	const output = JSON.parse(
		await runCommand(
			[
				"ffprobe",
				"-v",
				"error",
				"-show_entries",
				"format=duration:stream=codec_type,start_time,duration:stream_tags=DURATION",
				"-of",
				"json",
				path,
			],
			120_000,
			signal,
		),
	) as ProbeOutput;
	const endOf = (type: string) => {
		const stream = output.streams?.find((entry) => entry.codec_type === type);
		if (!stream) return null;
		// WebM only says where a track ends, in a tag.
		const end =
			stream.duration === undefined
				? parseClock(stream.tags?.DURATION)
				: (Number(stream.start_time) || 0) + Number(stream.duration);
		return Number.isFinite(end) ? end : null;
	};
	const picture = endOf("video");
	const sound = endOf("audio");
	return {
		picture,
		sound,
		last: Math.max(
			Number(output.format?.duration) || 0,
			picture ?? 0,
			sound ?? 0,
		),
	};
}

export type ImportContainer = "mp4" | "webm";

export function chooseContainer(
	codecs: Pick<SourceCodecs, "video" | "audio">,
): ImportContainer | null {
	if (
		codecs.video === "h264" &&
		(codecs.audio === null || codecs.audio === "aac")
	)
		return "mp4";
	if (
		(codecs.video === "vp9" ||
			codecs.video === "vp8" ||
			codecs.video === "av1") &&
		(codecs.audio === null ||
			codecs.audio === "opus" ||
			codecs.audio === "vorbis")
	)
		return "webm";
	return null;
}

export type AudioHandling = "copy" | "encode";
export type VideoHandling = "copy" | "encode";

const AAC_ENCODE_ARGS = ["-c:a", "aac", "-b:a", "128k"];
const H264_ENCODE_ARGS = [
	"-c:v",
	"libx264",
	"-preset",
	"fast",
	"-crf",
	"20",
	"-pix_fmt",
	"yuv420p",
	"-vf",
	"scale=trunc(iw/2)*2:trunc(ih/2)*2",
];

export function isAudioCopyFailure(error: unknown): boolean {
	return (
		error instanceof Error &&
		/Error parsing ADTS frame header|Error applying bitstream filters to an output packet for stream #1\b/.test(
			error.message,
		)
	);
}

export function buildRemuxArgs(
	inputArgs: string[],
	input: string,
	output: string,
	container: ImportContainer,
	hasAudio: boolean,
	audio: AudioHandling = "copy",
	h264Level: string | null = null,
	video: VideoHandling = "copy",
): string[] {
	const encodeVideo = video === "encode";
	return [
		"ffmpeg",
		"-hide_banner",
		"-nostdin",
		"-loglevel",
		"error",
		...inputArgs,
		"-i",
		input,
		"-map",
		"0:v:0",
		...(hasAudio ? ["-map", "0:a:0"] : []),
		"-dn",
		"-sn",
		...(encodeVideo
			? [...H264_ENCODE_ARGS, ...(hasAudio ? AAC_ENCODE_ARGS : [])]
			: hasAudio && audio === "encode"
				? ["-c:v", "copy", ...AAC_ENCODE_ARGS]
				: ["-c", "copy"]),
		...(container === "mp4" && h264Level && !encodeVideo
			? ["-bsf:v", `h264_metadata=level=${h264Level}`]
			: []),
		...(container === "mp4"
			? ["-movflags", "+faststart", "-f", "mp4"]
			: ["-f", "webm"]),
		"-y",
		output,
	];
}

export function buildAudioOnlyArgs(
	inputArgs: string[],
	input: string,
	output: string,
	audioCodec: string,
	duration: number | null,
	audio: AudioHandling = "copy",
): string[] {
	return [
		"ffmpeg",
		"-hide_banner",
		"-nostdin",
		"-loglevel",
		"error",
		"-f",
		"lavfi",
		"-i",
		`color=c=black:s=1280x720:r=30${duration ? `:d=${duration.toFixed(3)}` : ""}`,
		...inputArgs,
		"-i",
		input,
		"-map",
		"0:v:0",
		"-map",
		"1:a:0",
		"-shortest",
		"-dn",
		"-sn",
		"-c:v",
		"libx264",
		"-preset",
		"ultrafast",
		"-tune",
		"stillimage",
		"-pix_fmt",
		"yuv420p",
		"-threads",
		"2",
		...(audioCodec === "aac" && audio === "copy"
			? ["-c:a", "copy"]
			: AAC_ENCODE_ARGS),
		"-movflags",
		"+faststart",
		"-f",
		"mp4",
		"-y",
		output,
	];
}
