import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { FfmpegExitError, ffmpegErrorLines } from "../../lib/ffmpeg-errors";
import type { VideoMetadata } from "../../lib/job-manager";
import { decodeThreadsFromEnv } from "../../lib/media-common";
import {
	buildTranscodeEditArgs,
	renderEditedVideo,
} from "../../lib/media-edit";
import { probeVideo } from "../../lib/media-probe";
import {
	buildProcessVideoArgs,
	type ProcessVideoArgsInput,
	pickMobileSafeH264Level,
	probeVideoSourceTraits,
	processVideo,
	processVideoVbvCap,
	requireVideoSourceTraits,
	sourceHasAudio,
} from "../../lib/media-video";
import {
	buildNvencEncodeArgs,
	canDecodeOnGpu,
	encodeAttemptsBudgetMs,
	fitWithinEven,
	getVideoEncoderStatus,
	type NvencOptions,
	nvencCq,
	nvencFallbackReason,
	nvencOptionsFromEnv,
	recordNvencAttempt,
	selectedVideoEncoder,
} from "../../lib/nvenc-encoder";

const enabled = { CAP_MEDIA_VIDEO_ENCODER: "nvenc" };
const defaults: NvencOptions = {
	preset: "p1",
	cqOffset: 8,
	lookahead: 0,
	spatialAq: true,
	temporalAq: false,
	gpuDecodeCodecs: ["hevc", "av1"],
};
const opts: ProcessVideoArgsInput["opts"] = {
	maxWidth: 1920,
	maxHeight: 1080,
	preset: "medium",
	crf: 23,
	audioBitrate: "128k",
};
const nvencVideoArgs = [
	"-c:v",
	"h264_nvenc",
	"-preset",
	"p1",
	"-tune",
	"hq",
	"-rc",
	"vbr",
	"-cq",
	"31",
	"-b:v",
	"0",
	"-spatial-aq",
	"1",
	"-profile:v",
	"high",
	"-g",
	"60",
];
const vbv1080Args = ["-maxrate", "4500k", "-bufsize", "9000k"];
const vbv720Args = ["-maxrate", "2500k", "-bufsize", "5000k"];
const keyframeArgs = ["-g", "60"];
const gpuScale = "scale_cuda=format=nv12";
const cpuScale =
	"scale='min(1920,iw)':'min(1080,ih)':force_original_aspect_ratio=decrease,scale=trunc(iw/2)*2:trunc(ih/2)*2";

function metadata(
	width: number,
	height: number,
	videoCodec: string,
): VideoMetadata {
	return {
		duration: 10,
		width,
		height,
		fps: 30,
		videoCodec,
		audioCodec: "aac",
		audioChannels: 2,
		sampleRate: 48_000,
		bitrate: 0,
		fileSize: 0,
	};
}

function processArgs(
	source: VideoMetadata,
	overrides: Partial<ProcessVideoArgsInput> = {},
): ProcessVideoArgsInput {
	return {
		inputPath: "in.mp4",
		outputPath: "out.mp4",
		videoCodec: source.videoCodec,
		hasAudio: true,
		opts,
		targetH264Level: pickMobileSafeH264Level(source, opts).ffmpegValue,
		normalizeH264Level: false,
		videoTranscode: true,
		audioTranscode: false,
		extraInputArgs: [],
		extraOutputArgs: [],
		decodeThreads: "2",
		sourceWidth: source.width,
		sourceHeight: source.height,
		sourceFps: source.fps,
		...overrides,
	};
}

const outputTail = [
	"-c:a",
	"copy",
	"-movflags",
	"+faststart",
	"-progress",
	"pipe:2",
	"-y",
	"out.mp4",
];

describe("nvenc encoder selection", () => {
	test("is off unless CAP_MEDIA_VIDEO_ENCODER is nvenc", () => {
		expect(selectedVideoEncoder({})).toBe("libx264");
		expect(selectedVideoEncoder({ CAP_MEDIA_VIDEO_ENCODER: "x264" })).toBe(
			"libx264",
		);
		expect(selectedVideoEncoder({ CAP_MEDIA_VIDEO_ENCODER: "capcodec" })).toBe(
			"capcodec",
		);
		expect(selectedVideoEncoder(enabled)).toBe("nvenc");
		expect(nvencOptionsFromEnv({})).toBeNull();
		expect(
			nvencOptionsFromEnv({ CAP_MEDIA_VIDEO_ENCODER: "capcodec" }),
		).toBeNull();
		expect(getVideoEncoderStatus({})).toEqual({
			active: "libx264",
			nvenc: null,
		});
		expect(getVideoEncoderStatus(enabled, false)).toEqual({
			active: "nvenc",
			nvenc: null,
		});
	});

	test("uses p1, cq = crf + 8, no lookahead and spatial AQ by default", () => {
		expect(nvencOptionsFromEnv(enabled)).toEqual(defaults);
	});

	test("reads tuning overrides from the environment", () => {
		expect(
			nvencOptionsFromEnv({
				...enabled,
				CAP_NVENC_PRESET: " P7 ",
				CAP_NVENC_CQ_OFFSET: "-3",
				CAP_NVENC_LOOKAHEAD: "0",
				CAP_NVENC_SPATIAL_AQ: "off",
				CAP_NVENC_TEMPORAL_AQ: "1",
			}),
		).toEqual({
			preset: "p7",
			cqOffset: -3,
			lookahead: 0,
			spatialAq: false,
			temporalAq: true,
			gpuDecodeCodecs: ["hevc", "av1"],
		});
		expect(
			nvencOptionsFromEnv({
				...enabled,
				CAP_NVENC_GPU_DECODE_CODECS: "h264, HEVC,vp8,nope",
			})?.gpuDecodeCodecs,
		).toEqual(["h264", "hevc"]);
	});

	test("ignores invalid tuning overrides", () => {
		expect(
			nvencOptionsFromEnv({
				...enabled,
				CAP_NVENC_PRESET: "slow",
				CAP_NVENC_CQ_OFFSET: "2.5",
				CAP_NVENC_LOOKAHEAD: "64",
				CAP_NVENC_SPATIAL_AQ: "maybe",
				CAP_NVENC_TEMPORAL_AQ: "",
			}),
		).toEqual(defaults);
	});

	test("maps crf to a bounded cq", () => {
		expect(nvencCq(23, 2)).toBe("25");
		expect(nvencCq(18, 2)).toBe("20");
		expect(nvencCq(20.5, 0)).toBe("20.5");
		expect(nvencCq(50, 5)).toBe("51");
		expect(nvencCq(0, -4)).toBe("1");
		expect(nvencCq(Number.NaN, 2)).toBe("25");
	});

	test("builds constant-quality VBR encoder args", () => {
		expect(buildNvencEncodeArgs(defaults, 23)).toEqual(nvencVideoArgs);
		expect(
			buildNvencEncodeArgs(
				{ ...defaults, lookahead: 0, spatialAq: false, temporalAq: true },
				18,
			),
		).toEqual([
			"-c:v",
			"h264_nvenc",
			"-preset",
			"p1",
			"-tune",
			"hq",
			"-rc",
			"vbr",
			"-cq",
			"26",
			"-b:v",
			"0",
			"-temporal-aq",
			"1",
			"-profile:v",
			"high",
			"-g",
			"60",
		]);
	});

	test("fits the GPU resize to the CPU path's box and even dimensions", () => {
		expect(fitWithinEven(3840, 2160, 1920, 1080)).toEqual({
			width: 1920,
			height: 1080,
		});
		expect(fitWithinEven(3024, 1964, 1920, 1080)).toEqual({
			width: 1662,
			height: 1080,
		});
		expect(fitWithinEven(1079, 1919, 1920, 1080)).toEqual({
			width: 606,
			height: 1080,
		});
		expect(fitWithinEven(1281, 721, 1920, 1080)).toEqual({
			width: 1280,
			height: 720,
		});
	});

	test("decodes on the GPU only for configured, unrotated codecs", () => {
		for (const codec of ["hevc", "av1"]) {
			expect(canDecodeOnGpu(codec, 0)).toBe(true);
		}
		expect(canDecodeOnGpu("h264", 0)).toBe(false);
		expect(canDecodeOnGpu("h264", 0, ["h264"])).toBe(true);
		expect(canDecodeOnGpu("vp8", 0)).toBe(false);
		expect(canDecodeOnGpu("prores", 0)).toBe(false);
		expect(canDecodeOnGpu("hevc", 90)).toBe(false);
		expect(canDecodeOnGpu("h264", null)).toBe(false);
	});
});

describe("nvenc fallback", () => {
	test("reserves job time for the libx264 retry only when nvenc is on", () => {
		expect(encodeAttemptsBudgetMs(60_000, {})).toBe(60_000);
		expect(encodeAttemptsBudgetMs(60_000, enabled)).toBe(120_000);
	});

	test("falls back to libx264 on any failure that was not a cancellation", () => {
		expect(
			nvencFallbackReason(
				new Error("FFmpeg exited with code 1. Last stderr: No device"),
				false,
			),
		).toBe("FFmpeg exited with code 1. Last stderr: No device");
		expect(nvencFallbackReason("boom", false)).toBe("boom");
		expect(
			nvencFallbackReason(
				new Error(
					"https://bucket.s3.amazonaws.com/u/v/raw.mp4?X-Amz-Signature=abc: Server returned 403",
				),
				false,
			),
		).toBe("<url> Server returned 403");
		expect(nvencFallbackReason(new Error(""), false)).toBe("unknown error");
		expect(
			nvencFallbackReason(new Error("x".repeat(2000)), false),
		).toHaveLength(500);
		expect(nvencFallbackReason(new Error("killed"), true)).toBeNull();
	});

	test("leads with the encoder error printed before the progress tail", () => {
		const progress = [
			"frame=0",
			"fps=0.00",
			"stream_0_0_q=0.0",
			"bitrate=N/A",
			"total_size=0",
			"out_time_us=N/A",
			"out_time_ms=N/A",
			"out_time=N/A",
			"dup_frames=0",
			"drop_frames=0",
			"speed=N/A",
			"progress=end",
		];
		const stderr = [
			"Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'https://bucket.s3.us-east-1.amazonaws.com/user-123/video-456/raw.mp4?X-Amz-Credential=AKIAEXAMPLE%2F20261023&X-Amz-Signature=deadbeef':",
			"[h264_nvenc @ 0x5581c2a0] InitializeEncoder failed: invalid param (8): Invalid Level.",
			"[vost#0:0/h264_nvenc @ 0x5581c3b0] Error while opening encoder - maybe incorrect parameters such as bit_rate, rate, width or height.",
			"Error opening output file /tmp/cap-media-server/instance-1/user-123-out.mp4.",
			...progress,
			"Conversion failed!",
		];
		const reason = nvencFallbackReason(
			new FfmpegExitError(
				`FFmpeg exited with code 1. Last stderr: ${stderr.slice(-10).join(" | ")}`,
				ffmpegErrorLines(stderr.join("\n")),
			),
			false,
		);
		expect(reason).toStartWith(
			"[h264_nvenc @ 0x5581c2a0] InitializeEncoder failed: invalid param (8): Invalid Level.",
		);
		expect(reason).toContain("Error while opening encoder");
		expect(reason).toContain("Error opening output file <path>");
		expect(reason).toContain("Conversion failed!");
		expect(reason).not.toContain("amazonaws");
		expect(reason).not.toContain("X-Amz");
		expect(reason).not.toContain("user-123");
		expect(reason?.length).toBeLessThanOrEqual(500);
		expect(
			ffmpegErrorLines(
				"Reconfiguring filter graph because video parameters changed to yuv420p(tv), 1280x720\r\nprogress=continue\nerror_rate=0\n",
			),
		).toEqual([
			"Reconfiguring filter graph because video parameters changed to yuv420p(tv), 1280x720",
		]);
		expect(
			ffmpegErrorLines(
				[
					"[https @ 0x1] HTTP error 403 Forbidden",
					`[in#0 @ 0x2] Error opening input: Server returned 403 Forbidden (access denied)`,
				].join("\n"),
			),
		).toHaveLength(2);
		expect(
			nvencFallbackReason(
				new FfmpegExitError(
					"FFmpeg exited with code 1. Last stderr: Conversion failed!",
					[
						"Error opening input file https://bucket.example/raw.mp4?X-Amz-Signature=secret",
					],
				),
				false,
			),
		).toBe(
			"Error opening input file <url> || FFmpeg exited with code 1. Last stderr: Conversion failed!",
		);
	});

	test("reports the last attempt through the encoder status", () => {
		const before = getVideoEncoderStatus(enabled).nvenc;
		recordNvencAttempt("process", "No NVENC capable devices found");
		const fellBack = getVideoEncoderStatus(enabled).nvenc;
		expect(fellBack?.attempts).toBe((before?.attempts ?? 0) + 1);
		expect(fellBack?.fallbacks).toBe((before?.fallbacks ?? 0) + 1);
		expect(fellBack?.lastAttempt).toMatchObject({
			job: "process",
			fellBack: true,
			reason: "No NVENC capable devices found",
		});
		recordNvencAttempt("edit");
		const succeeded = getVideoEncoderStatus(enabled).nvenc;
		expect(succeeded?.fallbacks).toBe(fellBack?.fallbacks);
		expect(succeeded?.lastAttempt).toMatchObject({
			job: "edit",
			fellBack: false,
			reason: null,
		});
	});
});

describe("process video args", () => {
	test("a process encode is held to the length it is given, and only then", () => {
		const source = {
			duration: 10,
			width: 1920,
			height: 1080,
			fps: 30,
			videoCodec: "h264",
			audioCodec: "aac",
			audioChannels: 2,
			sampleRate: 48000,
			bitrate: 1_000_000,
			fileSize: 1_000_000,
		};
		const capped = buildProcessVideoArgs(
			processArgs(source, { maxOutputSeconds: 12 }),
		);
		expect(capped[capped.indexOf("-t") + 1]).toBe("12");
		expect(capped.indexOf("-t")).toBeGreaterThan(capped.lastIndexOf("-i"));
		expect(buildProcessVideoArgs(processArgs(source))).not.toContain("-t");
	});

	test("keeps the default libx264 args unchanged", () => {
		const source = metadata(3024, 1964, "h264");
		expect(buildProcessVideoArgs(processArgs(source))).toEqual([
			"ffmpeg",
			"-threads",
			"2",
			"-i",
			"in.mp4",
			"-c:v",
			"libx264",
			"-preset",
			"medium",
			"-crf",
			"23",
			...vbv1080Args,
			...keyframeArgs,
			"-vf",
			cpuScale,
			"-pix_fmt",
			"yuv420p",
			"-level:v",
			"4.2",
			...outputTail,
		]);
	});

	test("runs a 3024x1964 H.264 source fully on the GPU", () => {
		const source = metadata(3024, 1964, "h264");
		expect(
			buildProcessVideoArgs(
				processArgs(source, {
					nvenc: { options: defaults, gpuDecode: true },
				}),
			),
		).toEqual([
			"ffmpeg",
			"-threads",
			"2",
			"-hwaccel",
			"cuda",
			"-hwaccel_output_format",
			"cuda",
			"-c:v",
			"h264_cuvid",
			"-resize",
			"1662x1080",
			"-i",
			"in.mp4",
			...nvencVideoArgs,
			...vbv1080Args,
			"-vf",
			gpuScale,
			"-bsf:v",
			"h264_metadata=level=4.2",
			...outputTail,
		]);
	});

	test("pins a browser capture to its first output size on NVENC, and nothing else", () => {
		const filter = (
			source: VideoMetadata,
			overrides: Partial<ProcessVideoArgsInput> = {},
		) => {
			const args = buildProcessVideoArgs(processArgs(source, overrides));
			return args[args.indexOf("-vf") + 1];
		};
		const onNvenc = { nvenc: { options: defaults, gpuDecode: false } };
		expect(filter(metadata(1736, 982, "vp9"), onNvenc)).toBe(
			`${cpuScale},scale=1736:982,setsar=1`,
		);
		expect(filter(metadata(2560, 1600, "vp8"), onNvenc)).toBe(
			`${cpuScale},scale=1728:1080,setsar=1`,
		);
		expect(filter(metadata(1179, 2556, "vp9"), onNvenc)).toBe(
			`${cpuScale},scale=498:1080,setsar=1`,
		);
		expect(filter(metadata(1736, 982, "vp9"))).toBe(cpuScale);
		expect(filter(metadata(1736, 982, "h264"), onNvenc)).toBe(cpuScale);
		expect(
			filter(metadata(1736, 982, "vp9"), {
				...onNvenc,
				sourceWidth: undefined,
				sourceHeight: undefined,
			}),
		).toBe(cpuScale);
	});

	test("converts a 4K HDR source to standard range on the CPU at the size it is encoded at", () => {
		const source = metadata(3840, 2160, "hevc");
		const sdrColor = [
			"-color_primaries",
			"bt709",
			"-color_trc",
			"bt709",
			"-colorspace",
			"bt709",
			"-color_range",
			"tv",
		];
		const toSdr =
			"zscale=w=1920:h=1080:tin=smpte2084:pin=bt2020:min=bt2020nc:t=linear:npl=203," +
			"format=gbrpf32le,zscale=p=bt709," +
			"tonemap=tonemap=mobius:param=0.3:peak=4.93:desat=0," +
			"zscale=t=bt709:m=bt709:r=tv,format=yuv420p";
		expect(
			buildProcessVideoArgs(
				processArgs(source, {
					inputPath: "in.mov",
					hdr: "smpte2084",
					nvenc: { options: defaults, gpuDecode: true },
				}),
			),
		).toEqual([
			"ffmpeg",
			"-threads",
			"2",
			"-i",
			"in.mov",
			...nvencVideoArgs,
			...vbv1080Args,
			"-vf",
			`${toSdr},${cpuScale}`,
			"-pix_fmt",
			"yuv420p",
			"-bsf:v",
			"h264_metadata=level=4.2",
			...sdrColor,
			...outputTail,
		]);
		expect(
			buildProcessVideoArgs(
				processArgs(source, { inputPath: "in.mov", hdr: "arib-std-b67" }),
			),
		).toEqual([
			"ffmpeg",
			"-threads",
			"2",
			"-i",
			"in.mov",
			"-c:v",
			"libx264",
			"-preset",
			"medium",
			"-crf",
			"23",
			...vbv1080Args,
			...keyframeArgs,
			"-vf",
			`${toSdr.replace("smpte2084", "arib-std-b67")},${cpuScale}`,
			"-pix_fmt",
			"yuv420p",
			"-level:v",
			"4.2",
			...sdrColor,
			...outputTail,
		]);
	});

	test("converts an HDR source from the colours it declares", () => {
		const source = metadata(3840, 2160, "hevc");
		const filter = (hdrColor: ProcessVideoArgsInput["hdrColor"]) => {
			const args = buildProcessVideoArgs(
				processArgs(source, { hdr: "arib-std-b67", hdrColor }),
			);
			return args[args.indexOf("-vf") + 1];
		};
		const toSdr = (primaries: string, matrix: string) =>
			`zscale=w=1920:h=1080:tin=arib-std-b67:pin=${primaries}:min=${matrix}:t=linear:npl=203,` +
			"format=gbrpf32le,zscale=p=bt709," +
			"tonemap=tonemap=mobius:param=0.3:peak=4.93:desat=0," +
			`zscale=t=bt709:m=bt709:r=tv,format=yuv420p,${cpuScale}`;
		expect(filter({ primaries: "bt709", matrix: "bt709" })).toBe(
			toSdr("bt709", "bt709"),
		);
		expect(filter({ primaries: "smpte432", matrix: "bt2020nc" })).toBe(
			toSdr("smpte432", "bt2020nc"),
		);
		expect(filter(undefined)).toBe(toSdr("bt2020", "bt2020nc"));
		expect(filter({ primaries: "bt2020", matrix: "unknown" })).toBe(
			toSdr("bt2020", "bt2020nc"),
		);
		for (const untagged of [
			{ primaries: null, matrix: null },
			{ primaries: "unknown", matrix: "unknown" },
		]) {
			expect(filter(untagged)).toBe(toSdr("bt2020:p=bt2020", "bt2020nc"));
		}
	});

	test("encodes audio the probe cannot name instead of leaving it out", () => {
		const source = metadata(1920, 1080, "h264");
		const args = buildProcessVideoArgs(
			processArgs(source, {
				hasAudio: sourceHasAudio({ audioCodec: null, audioChannels: 2 }),
				audioTranscode: true,
			}),
		);
		expect(args).not.toContain("-an");
		expect(args[args.indexOf("-c:a") + 1]).toBe("aac");
	});

	test("decides whether a source has audio from its track", () => {
		expect(sourceHasAudio({ audioCodec: null, audioChannels: 6 })).toBe(true);
		expect(sourceHasAudio({ audioCodec: "aac", audioChannels: 2 })).toBe(true);
		expect(sourceHasAudio({ audioCodec: "opus", audioChannels: null })).toBe(
			true,
		);
		expect(sourceHasAudio({ audioCodec: null, audioChannels: null })).toBe(
			false,
		);
	});

	test("runs a 4K HEVC source fully on the GPU", () => {
		const source = metadata(3840, 2160, "hevc");
		expect(
			buildProcessVideoArgs(
				processArgs(source, {
					inputPath: "in.mov",
					audioTranscode: true,
					nvenc: { options: defaults, gpuDecode: true },
				}),
			),
		).toEqual([
			"ffmpeg",
			"-threads",
			"2",
			"-hwaccel",
			"cuda",
			"-hwaccel_output_format",
			"cuda",
			"-c:v",
			"hevc_cuvid",
			"-resize",
			"1920x1080",
			"-i",
			"in.mov",
			...nvencVideoArgs,
			...vbv1080Args,
			"-vf",
			gpuScale,
			"-bsf:v",
			"h264_metadata=level=4.2",
			"-c:a",
			"aac",
			"-b:a",
			"128k",
			"-movflags",
			"+faststart",
			"-progress",
			"pipe:2",
			"-y",
			"out.mp4",
		]);
	});

	test("keeps -bf 0 for a 1080p VP9 webm", () => {
		const source = metadata(1920, 1080, "vp9");
		expect(
			buildProcessVideoArgs(
				processArgs(source, {
					inputPath: "in.webm",
					audioTranscode: true,
					nvenc: { options: defaults, gpuDecode: true },
				}),
			),
		).toEqual([
			"ffmpeg",
			"-threads",
			"2",
			"-hwaccel",
			"cuda",
			"-hwaccel_output_format",
			"cuda",
			"-c:v",
			"vp9_cuvid",
			"-i",
			"in.webm",
			...nvencVideoArgs,
			...vbv1080Args,
			"-vf",
			gpuScale,
			"-bsf:v",
			"h264_metadata=level=4.2",
			"-bf",
			"0",
			"-c:a",
			"aac",
			"-b:a",
			"128k",
			"-movflags",
			"+faststart",
			"-progress",
			"pipe:2",
			"-y",
			"out.mp4",
		]);
	});

	test("scales on the CPU before NVENC when the GPU cannot decode", () => {
		const source = metadata(1280, 720, "vp8");
		expect(
			buildProcessVideoArgs(
				processArgs(source, {
					inputPath: "in.webm",
					decodeThreads: "4",
					extraInputArgs: ["-fflags", "+genpts"],
					extraOutputArgs: ["-max_muxing_queue_size", "4096"],
					nvenc: { options: defaults, gpuDecode: false },
				}),
			),
		).toEqual([
			"ffmpeg",
			"-threads",
			"4",
			"-fflags",
			"+genpts",
			"-i",
			"in.webm",
			...nvencVideoArgs,
			...vbv720Args,
			"-vf",
			`${cpuScale},scale=1280:720,setsar=1`,
			"-pix_fmt",
			"yuv420p",
			"-bsf:v",
			"h264_metadata=level=4.2",
			"-bf",
			"0",
			"-c:a",
			"copy",
			"-movflags",
			"+faststart",
			"-max_muxing_queue_size",
			"4096",
			"-progress",
			"pipe:2",
			"-y",
			"out.mp4",
		]);
	});

	test("never touches level normalization or stream copies", () => {
		const source = metadata(1920, 1080, "h264");
		const nvenc = { options: defaults, gpuDecode: false };
		expect(
			buildProcessVideoArgs(
				processArgs(source, { normalizeH264Level: true, nvenc }),
			),
		).toEqual([
			"ffmpeg",
			"-threads",
			"2",
			"-i",
			"in.mp4",
			"-c:v",
			"copy",
			"-bsf:v",
			"h264_metadata=level=4.2",
			...outputTail,
		]);
		expect(
			buildProcessVideoArgs(
				processArgs(source, { videoTranscode: false, hasAudio: false }),
			),
		).toEqual([
			"ffmpeg",
			"-threads",
			"2",
			"-i",
			"in.mp4",
			"-c:v",
			"copy",
			"-an",
			...outputTail.slice(2),
		]);
	});
});

describe("process video bitrate caps", () => {
	test("caps each output at the tier its short side is nearest to", () => {
		expect(processVideoVbvCap(2160)).toEqual({
			maxrate: "14000k",
			bufsize: "28000k",
		});
		expect(processVideoVbvCap(1080).maxrate).toBe("4500k");
		expect(processVideoVbvCap(1050).maxrate).toBe("4500k");
		expect(processVideoVbvCap(720).maxrate).toBe("2500k");
		expect(processVideoVbvCap(480).maxrate).toBe("1200k");
		expect(processVideoVbvCap(240).maxrate).toBe("700k");
	});

	test("caps a portrait output by its short side", () => {
		const args = buildProcessVideoArgs(
			processArgs(metadata(1080, 1920, "h264"), {
				opts: { ...opts, maxWidth: 1920, maxHeight: 1920 },
			}),
		);
		expect(args[args.indexOf("-maxrate") + 1]).toBe("4500k");
		expect(args[args.indexOf("-g") + 1]).toBe("60");
	});
});

describe("source traits", () => {
	const fixture = (name: string) =>
		join(import.meta.dir, "..", "fixtures", name);

	test("reads HDR and rotation in one probe", async () => {
		const hdrColor = { primaries: "bt2020", matrix: "bt2020nc" };
		expect(await probeVideoSourceTraits(fixture("test-rotated.mp4"))).toEqual({
			rotation: 90,
			hdr: "smpte2084",
			hdrColor,
		});
		expect(
			await probeVideoSourceTraits(fixture("test-hdr-tagged.mp4")),
		).toEqual({ rotation: 0, hdr: "smpte2084", hdrColor });
	});

	test("plans an encode from the same traits", async () => {
		expect(
			await requireVideoSourceTraits(fixture("test-hdr-tagged.mp4")),
		).toEqual(await probeVideoSourceTraits(fixture("test-hdr-tagged.mp4")));
		expect(
			await requireVideoSourceTraits(fixture("test-with-audio.mp4")),
		).toEqual({ rotation: 0, hdr: null });
	});

	test("refuses to plan an encode for a source that cannot be probed", async () => {
		await expect(
			requireVideoSourceTraits(fixture("missing.mp4")),
		).rejects.toThrow(
			"Could not read the colour information of the source video",
		);
	});

	test("refuses Dolby Vision profile 5, which has no convertible base layer", async () => {
		expect(
			await probeVideoSourceTraits(fixture("test-dolby-vision-p5.mp4")),
		).toEqual({ rotation: 0, hdr: null });
		await expect(
			requireVideoSourceTraits(fixture("test-dolby-vision-p5.mp4")),
		).rejects.toThrow("Dolby Vision profile 5");
	});

	test("stops with the cancellation when the job is cancelled mid probe", async () => {
		const cancelled = new AbortController();
		cancelled.abort(new Error("cancelled by the caller"));
		await expect(
			requireVideoSourceTraits(
				fixture("test-with-audio.mp4"),
				cancelled.signal,
			),
		).rejects.toThrow("cancelled by the caller");
	});

	test("reports a standard range, unrotated source as neither", async () => {
		expect(
			await probeVideoSourceTraits(fixture("test-with-audio.mp4")),
		).toEqual({ rotation: 0, hdr: null });
	});

	test("reports nothing known for a file that cannot be probed", async () => {
		expect(await probeVideoSourceTraits(fixture("missing.mp4"))).toEqual({
			rotation: null,
			hdr: null,
		});
	});
});

describe("edit re-encode args", () => {
	const range = [{ start: 1, end: 3 }];

	test("swaps libx264 for NVENC and keeps the rest of the edit graph", () => {
		const libx264 = buildTranscodeEditArgs("in.mp4", range, "out.mp4", true);
		const nvenc = buildTranscodeEditArgs(
			"in.mp4",
			range,
			"out.mp4",
			true,
			30,
			defaults,
		);
		expect(libx264.slice(libx264.indexOf("[v]") + 1)).toEqual([
			"-c:v",
			"libx264",
			"-preset",
			"fast",
			"-crf",
			"18",
			"-pix_fmt",
			"yuv420p",
			"-enc_time_base:v",
			"1/30",
			"-map",
			"[a]",
			"-c:a",
			"aac",
			"-b:a",
			"160k",
			"-movflags",
			"+faststart",
			"out.mp4",
		]);
		expect(nvenc).toEqual([
			"ffmpeg",
			"-hide_banner",
			"-y",
			"-ss",
			"1.000",
			"-t",
			"2.000",
			"-i",
			"in.mp4",
			"-filter_complex",
			"[0:v:0]fps=30,setpts=PTS-STARTPTS[v0];[0:a:0]asetpts=PTS-STARTPTS[a0];[v0][a0]concat=n=1:v=1:a=1[v][a]",
			"-map",
			"[v]",
			"-c:v",
			"h264_nvenc",
			"-preset",
			"p1",
			"-tune",
			"hq",
			"-rc",
			"vbr",
			"-cq",
			"26",
			"-b:v",
			"0",
			"-spatial-aq",
			"1",
			"-profile:v",
			"high",
			"-g",
			"60",
			"-pix_fmt",
			"yuv420p",
			"-enc_time_base:v",
			"1/30",
			"-map",
			"[a]",
			"-c:a",
			"aac",
			"-b:a",
			"160k",
			"-movflags",
			"+faststart",
			"out.mp4",
		]);
	});
});

describe("decode thread overrides", () => {
	test("keep today's defaults unless set to a valid count", () => {
		const name = "MEDIA_SERVER_VERIFY_DECODE_THREADS";
		expect(decodeThreadsFromEnv(name, 1, {})).toBe("1");
		expect(decodeThreadsFromEnv(name, 1, { [name]: " " })).toBe("1");
		expect(decodeThreadsFromEnv(name, 1, { [name]: "4" })).toBe("4");
		expect(decodeThreadsFromEnv(name, 2, { [name]: "0" })).toBe("0");
		expect(decodeThreadsFromEnv(name, 2, { [name]: "-1" })).toBe("2");
		expect(decodeThreadsFromEnv(name, 2, { [name]: "1.5" })).toBe("2");
		expect(decodeThreadsFromEnv(name, 2, { [name]: "65" })).toBe("2");
		expect(decodeThreadsFromEnv(name, 2, { [name]: "auto" })).toBe("2");
	});
});

describe("nvenc jobs on hosts without an NVENC device", () => {
	const fixture = join(
		import.meta.dir,
		"..",
		"fixtures",
		"test-with-audio.mp4",
	);

	async function withNvencEnv<T>(run: () => Promise<T>): Promise<T> {
		const previous = process.env.CAP_MEDIA_VIDEO_ENCODER;
		process.env.CAP_MEDIA_VIDEO_ENCODER = "nvenc";
		try {
			return await run();
		} finally {
			if (previous === undefined) delete process.env.CAP_MEDIA_VIDEO_ENCODER;
			else process.env.CAP_MEDIA_VIDEO_ENCODER = previous;
		}
	}

	function expectRecordedAttempt(job: "process" | "edit", attempts: number) {
		const status = getVideoEncoderStatus(enabled).nvenc;
		expect(status?.attempts).toBe(attempts + 1);
		expect(status?.lastAttempt?.job).toBe(job);
		if (status?.lastAttempt?.fellBack) {
			expect(status.lastAttempt.reason).toBeString();
		}
	}

	test("does not start the encoder once the job is cancelled", async () => {
		const metadata = await probeVideo(`file://${fixture}`);
		const attempts = getVideoEncoderStatus(enabled).nvenc?.attempts ?? 0;
		const controller = new AbortController();
		controller.abort();
		await expect(
			withNvencEnv(() =>
				processVideo(
					fixture,
					metadata,
					{ maxWidth: 160, maxHeight: 120 },
					undefined,
					controller.signal,
				),
			),
		).rejects.toThrow(/aborted|cancelled/);
		expect(getVideoEncoderStatus(enabled).nvenc?.attempts ?? 0).toBe(attempts);
	});

	test("still produces the transcode", async () => {
		const metadata = await probeVideo(`file://${fixture}`);
		const attempts = getVideoEncoderStatus(enabled).nvenc?.attempts ?? 0;
		const output = await withNvencEnv(() =>
			processVideo(fixture, metadata, { maxWidth: 160, maxHeight: 120 }),
		);
		try {
			const result = await probeVideo(`file://${output.path}`);
			expect(result.videoCodec).toBe("h264");
			expect(result.width).toBe(160);
			expect(result.height).toBe(120);
			expect(result.audioCodec).toBe("aac");
			expectRecordedAttempt("process", attempts);
			const lastAttempt = getVideoEncoderStatus(enabled).nvenc?.lastAttempt;
			if (lastAttempt?.fellBack) {
				const [cause] = lastAttempt.reason?.split(" || ") ?? [];
				expect(cause).not.toStartWith("FFmpeg exited");
				expect(cause).not.toMatch(/out_time=|total_size=|progress=/);
			}
		} finally {
			await output.cleanup();
		}
	});

	test("still renders the edit", async () => {
		const metadata = await probeVideo(`file://${fixture}`);
		const attempts = getVideoEncoderStatus(enabled).nvenc?.attempts ?? 0;
		const output = await withNvencEnv(() =>
			renderEditedVideo({
				inputPath: fixture,
				keepRanges: [{ start: 0, end: 0.5 }],
				metadata,
			}),
		);
		try {
			const result = await probeVideo(`file://${output.path}`);
			expect(result.videoCodec).toBe("h264");
			expect(result.audioCodec).toBe("aac");
			expectRecordedAttempt("edit", attempts);
		} finally {
			await output.cleanup();
		}
	});
});

describe("nvenc jobs on hosts with an NVENC device", () => {
	const hasNvenc =
		spawnSync("ffmpeg", [
			"-v",
			"error",
			"-f",
			"lavfi",
			"-i",
			"testsrc2=s=256x144:d=0.2",
			"-c:v",
			"h264_nvenc",
			"-f",
			"null",
			"-",
		]).status === 0;
	const sections = [
		{ width: 320, height: 240 },
		{ width: 320, height: 180 },
		{ width: 352, height: 240 },
	];
	let directory: string;
	let resizing: string;
	let wobble: string;

	beforeAll(() => {
		directory = mkdtempSync(join(tmpdir(), "nvenc-resize-"));
		resizing = join(directory, "resizing.webm");
		if (!hasNvenc) return;
		// One VP9 stream whose frame size changes twice, the way a browser capture does when its tab is resized.
		const parts = sections.map(({ width, height }, index) => {
			const part = join(directory, `part-${index}.webm`);
			execFileSync("ffmpeg", [
				"-v",
				"error",
				"-f",
				"lavfi",
				"-i",
				`testsrc2=s=${width}x${height}:r=30:d=1`,
				"-c:v",
				"libvpx-vp9",
				"-deadline",
				"realtime",
				"-g",
				"30",
				"-y",
				part,
			]);
			return part;
		});
		const list = join(directory, "parts.txt");
		writeFileSync(list, parts.map((part) => `file '${part}'`).join("\n"));
		execFileSync("ffmpeg", [
			"-v",
			"error",
			"-f",
			"concat",
			"-safe",
			"0",
			"-i",
			list,
			"-c",
			"copy",
			"-y",
			resizing,
		]);
		wobble = join(directory, "wobble.webm");
		const wobbleParts = [
			"1736x982",
			"1734x980",
			"1736x982",
			"1920x1062",
			"878x512",
			"1734x980",
		].map((size, index) => {
			const part = join(directory, `wobble-${index}.webm`);
			execFileSync("ffmpeg", [
				"-v",
				"error",
				"-f",
				"lavfi",
				"-i",
				`testsrc2=s=${size}:r=30:d=0.5`,
				"-c:v",
				"libvpx-vp9",
				"-deadline",
				"realtime",
				"-cpu-used",
				"8",
				"-y",
				part,
			]);
			return part;
		});
		const wobbleList = join(directory, "wobble.txt");
		writeFileSync(
			wobbleList,
			wobbleParts.map((part) => `file '${part}'`).join("\n"),
		);
		execFileSync("ffmpeg", [
			"-v",
			"error",
			"-f",
			"concat",
			"-safe",
			"0",
			"-i",
			wobbleList,
			"-c",
			"copy",
			"-y",
			wobble,
		]);
	});

	afterAll(() => rmSync(directory, { recursive: true, force: true }));

	function sectionSsim(output: string, index: number) {
		const { width, height } = sections[0] as { width: number; height: number };
		const start = (index + 0.2).toString();
		const stderr = spawnSync("ffmpeg", [
			"-hide_banner",
			"-ss",
			start,
			"-t",
			"0.6",
			"-i",
			output,
			"-ss",
			start,
			"-t",
			"0.6",
			"-i",
			resizing,
			"-filter_complex",
			`[1:v]scale=${width}:${height},format=yuv420p[ref];[0:v]format=yuv420p[out];[out][ref]ssim`,
			"-f",
			"null",
			"-",
		]).stderr.toString();
		return Number(stderr.match(/All:([0-9.]+)/)?.[1] ?? 0);
	}

	test.skipIf(!hasNvenc)(
		"keeps NVENC when a capture shrinks by two pixels and grows back",
		async () => {
			const metadata = await probeVideo(`file://${wobble}`);
			const before = getVideoEncoderStatus(enabled).nvenc;
			const previous = process.env.CAP_MEDIA_VIDEO_ENCODER;
			process.env.CAP_MEDIA_VIDEO_ENCODER = "nvenc";
			let output: Awaited<ReturnType<typeof processVideo>> | undefined;
			try {
				output = await processVideo(wobble, metadata, {
					maxWidth: 1920,
					maxHeight: 1080,
				});
				const after = getVideoEncoderStatus(enabled).nvenc;
				expect(after?.fallbacks).toBe(before?.fallbacks ?? 0);
				const frames = execFileSync("ffprobe", [
					"-v",
					"error",
					"-select_streams",
					"v:0",
					"-show_entries",
					"frame=width,height",
					"-of",
					"csv=p=0",
					output.path,
				])
					.toString()
					.trim()
					.split("\n");
				expect(frames).toHaveLength(90);
				expect(new Set(frames)).toEqual(new Set(["1736,982"]));
			} finally {
				await output?.cleanup();
				if (previous === undefined) delete process.env.CAP_MEDIA_VIDEO_ENCODER;
				else process.env.CAP_MEDIA_VIDEO_ENCODER = previous;
			}
		},
	);

	test.skipIf(!hasNvenc)(
		"keeps NVENC and scales every frame to the first size when the capture resizes",
		async () => {
			const metadata = await probeVideo(`file://${resizing}`);
			const before = getVideoEncoderStatus(enabled).nvenc;
			const previous = process.env.CAP_MEDIA_VIDEO_ENCODER;
			process.env.CAP_MEDIA_VIDEO_ENCODER = "nvenc";
			let output: Awaited<ReturnType<typeof processVideo>> | undefined;
			try {
				output = await processVideo(resizing, metadata, {
					maxWidth: 1920,
					maxHeight: 1080,
				});
				const after = getVideoEncoderStatus(enabled).nvenc;
				expect(after?.attempts).toBe((before?.attempts ?? 0) + 1);
				expect(after?.fallbacks).toBe(before?.fallbacks ?? 0);
				const frames = execFileSync("ffprobe", [
					"-v",
					"error",
					"-select_streams",
					"v:0",
					"-show_entries",
					"frame=width,height",
					"-of",
					"csv=p=0",
					output.path,
				])
					.toString()
					.trim()
					.split("\n");
				expect(frames).toHaveLength(90);
				expect(new Set(frames)).toEqual(new Set(["320,240"]));
				for (const index of sections.keys())
					expect(sectionSsim(output.path, index)).toBeGreaterThan(0.9);
			} finally {
				await output?.cleanup();
				if (previous === undefined) delete process.env.CAP_MEDIA_VIDEO_ENCODER;
				else process.env.CAP_MEDIA_VIDEO_ENCODER = previous;
			}
		},
	);
});
