import { afterAll, describe, expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
	buildStreamCopySegmentArgs,
	buildTranscodeEditArgs,
	buildTranscodeSegmentArgs,
	normalizeEditRanges,
	renderEditedVideo,
} from "../../lib/media-edit";
import { probeVideo } from "../../lib/media-probe";

const FIXTURES_DIR = join(import.meta.dir, "..", "fixtures");
const TEST_VIDEO_WITH_AUDIO = join(FIXTURES_DIR, "test-with-audio.mp4");
const TEST_VIDEO_NO_AUDIO = join(FIXTURES_DIR, "test-no-audio.mp4");

const tempFiles: string[] = [];

function readH264Encoding(filePath: string) {
	const result = JSON.parse(
		execFileSync("ffprobe", [
			"-hide_banner",
			"-v",
			"error",
			"-select_streams",
			"v:0",
			"-show_entries",
			"stream=level,time_base",
			"-of",
			"json",
			filePath,
		]).toString(),
	) as {
		streams?: Array<{ level: number; time_base: string }>;
	};
	const stream = result.streams?.[0];
	if (!stream) {
		throw new Error("Edited video has no H.264 stream");
	}
	return { level: stream.level, timeBase: stream.time_base };
}

function decode(filePath: string, args: string[]) {
	return execFileSync("ffmpeg", ["-v", "error", "-i", filePath, ...args, "-"], {
		maxBuffer: 64 * 1024 * 1024,
	});
}

function readPictureAndSound(filePath: string) {
	const frames = decode(filePath, [
		"-an",
		"-vf",
		"fps=30,scale=1:1",
		"-pix_fmt",
		"gray",
		"-f",
		"rawvideo",
	]);
	const sound = decode(filePath, ["-vn", "-ac", "1", "-f", "u8"]);
	return {
		brightnessAt: (seconds: number) => frames[Math.round(seconds * 30)],
		flash: frames.findIndex((brightness) => brightness > 200) / 30,
		beep: sound.findIndex((sample) => Math.abs(sample - 128) > 8) / 48000,
	};
}

afterAll(() => {
	for (const file of tempFiles) {
		if (existsSync(file)) {
			rmSync(file);
		}
	}
});

describe("media edit helpers", () => {
	test("normalizes edit ranges", () => {
		expect(
			normalizeEditRanges(
				[
					{ start: 3, end: 5 },
					{ start: -1, end: 0.01 },
					{ start: 8, end: 12 },
				],
				10,
			),
		).toEqual([
			{ start: 3, end: 5 },
			{ start: 8, end: 10 },
		]);
	});

	test("keeps a minimum-length range wherever it sits", () => {
		expect(
			normalizeEditRanges(
				[
					{ start: 0, end: 2 },
					{ start: 7, end: 7.05 },
				],
				12,
			),
		).toEqual([
			{ start: 0, end: 2 },
			{ start: 7, end: 7.05 },
		]);
	});

	test("merges ranges within one millisecond and drops short clips", () => {
		expect(
			normalizeEditRanges(
				[
					{ start: 0, end: 1 },
					{ start: 1.001, end: 2 },
					{ start: 3, end: 3.02 },
				],
				5,
			),
		).toEqual([{ start: 0, end: 2 }]);
	});

	test("preserves cuts shorter than the minimum kept clip duration", () => {
		const ranges = [
			{ start: 0, end: 1 },
			{ start: 1.002, end: 2 },
			{ start: 2.02, end: 3 },
			{ start: 3.05, end: 4 },
		];
		expect(normalizeEditRanges(ranges, 4)).toEqual(ranges);
	});

	test("builds stream-copy segment args", () => {
		const args = buildStreamCopySegmentArgs(
			"/input.mp4",
			{
				start: 1,
				end: 3.25,
			},
			"/segment.mp4",
		);

		expect(args).toContain("copy");
		expect(args).toContain("-avoid_negative_ts");
		expect(args).toContain("2.250");
	});

	test("builds no-audio transcode args", () => {
		const args = buildTranscodeSegmentArgs(
			"/input.mp4",
			{ start: 0, end: 1 },
			"/segment.mp4",
			false,
		);

		expect(args).toContain("libx264");
		expect(args).toContain(
			"[0:v:0]fps=30,trim=start=0.000:end=1.000,setpts=PTS-STARTPTS[v]",
		);
		expect(args).toContain("-an");
		expect(args).not.toContain("0:a:0?");
	});

	test("builds audio transcode args", () => {
		const args = buildTranscodeSegmentArgs(
			"/input.mp4",
			{ start: 0, end: 1 },
			"/segment.mp4",
			true,
		);

		expect(args).toContain("aac");
		expect(args).toContain(
			"[0:v:0]fps=30,trim=start=0.000:end=1.000,setpts=PTS-STARTPTS[v];[0:a:0]atrim=start=0.000:end=1.000,asetpts=PTS-STARTPTS[a]",
		);
		expect(args).toContain("[a]");
	});

	test("builds a bounded multi-input transcode graph", () => {
		const args = buildTranscodeEditArgs(
			"/input.mp4",
			[
				{ start: 0, end: 1 },
				{ start: 1.2, end: 2 },
				{ start: 2.3, end: 3 },
			],
			"/output.mp4",
			true,
			60,
		);
		const filter = args[args.indexOf("-filter_complex") + 1];

		expect(args.filter((value) => value === "-i")).toHaveLength(3);
		expect(args.filter((value) => value === "-ss")).toHaveLength(3);
		expect(filter).toContain("concat=n=3:v=1:a=1[v][a]");
		expect(filter).toContain(
			"[1:v:0]fps=60:start_time=0,trim=end_frame=48[v1]",
		);
		expect(filter).toContain(
			"[2:a:0]atrim=start=0:end=0.700,aresample=async=1:first_pts=0[a2]",
		);
		expect(args[args.indexOf("-enc_time_base:v") + 1]).toBe("1/60");
	});

	test("pins fractional frame rates to a safe encoder time base", () => {
		const args = buildTranscodeEditArgs(
			"/input.mp4",
			[{ start: 0, end: 1 }],
			"/output.mp4",
			true,
			29.97,
		);

		expect(args[args.indexOf("-enc_time_base:v") + 1]).toBe("1/29.97");
	});

	test("rejects unbounded transcode graphs", () => {
		expect(() =>
			buildTranscodeEditArgs(
				"/input.mp4",
				Array.from({ length: 5 }, (_, index) => ({
					start: index,
					end: index + 0.5,
				})),
				"/output.mp4",
				true,
			),
		).toThrow("Transcode batches must contain 1-4 ranges");
	});
});

describe("renderEditedVideo integration tests", () => {
	test("renders an edited mp4 with audio using the real ffmpeg path", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);
		const progressUpdates: number[] = [];

		const editedFile = await renderEditedVideo({
			inputPath: TEST_VIDEO_WITH_AUDIO,
			keepRanges: [
				{ start: 0.08, end: 0.16 },
				{ start: 0.24, end: 0.32 },
				{ start: 0.4, end: 0.48 },
				{ start: 0.56, end: 0.64 },
				{ start: 0.72, end: 0.8 },
			],
			metadata,
			onProgress: (progress) => {
				progressUpdates.push(progress);
			},
		});
		tempFiles.push(editedFile.path);

		const outputMetadata = await probeVideo(`file://${editedFile.path}`);
		expect(outputMetadata.videoCodec).toBe("h264");
		expect(outputMetadata.audioCodec).toBe("aac");
		expect(outputMetadata.duration).toBeGreaterThan(0.3);
		expect(outputMetadata.duration).toBeLessThan(metadata.duration + 0.2);
		expect(progressUpdates.length).toBeGreaterThan(0);
		expect(progressUpdates.at(-1)).toBe(75);
		const encoding = readH264Encoding(editedFile.path);
		expect(encoding.level).toBeLessThanOrEqual(42);
		expect(encoding.timeBase).not.toBe("1/1000000");

		await editedFile.cleanup();
	}, 60000);

	test("renders an edited mp4 without adding an audio track", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_NO_AUDIO}`);

		const editedFile = await renderEditedVideo({
			inputPath: TEST_VIDEO_NO_AUDIO,
			keepRanges: [{ start: 0, end: 0.6 }],
			metadata,
		});
		tempFiles.push(editedFile.path);

		const outputMetadata = await probeVideo(`file://${editedFile.path}`);
		expect(outputMetadata.videoCodec).toBe("h264");
		expect(outputMetadata.audioCodec).toBeNull();
		expect(outputMetadata.duration).toBeGreaterThan(0.2);
		expect(outputMetadata.duration).toBeLessThan(metadata.duration + 0.2);
		const encoding = readH264Encoding(editedFile.path);
		expect(encoding.level).toBeLessThanOrEqual(42);
		expect(encoding.timeBase).not.toBe("1/1000000");

		await editedFile.cleanup();
	}, 60000);

	test("keeps picture and sound together when a cut starts on a still screen", async () => {
		const source = join(tmpdir(), `cap-still-screen-${randomUUID()}.mp4`);
		tempFiles.push(source);
		const picture = [
			"color=black:s=64x64:r=30:d=5",
			"drawbox=color=0x505050:t=fill:enable='gte(t,3)'",
			"drawbox=color=white:t=fill:enable='gte(t,4)'",
			"select='not(between(t,1.01,2.99))'",
		].join(",");
		const sound = "sine=1000:d=5:r=48000,volume='gte(t,4)':eval=frame";
		// Reordered frames let the keyframe at 3 s be decoded, and so be found by
		// a seek, long before it is shown.
		execFileSync("ffmpeg", [
			...["-v", "error", "-f", "lavfi", "-i", picture],
			...["-f", "lavfi", "-i", sound, "-fps_mode", "vfr"],
			...["-c:v", "libx264", "-bf", "3", "-force_key_frames", "3"],
			...["-c:a", "aac", source],
		]);

		const editedFile = await renderEditedVideo({
			inputPath: source,
			keepRanges: [{ start: 2, end: 5 }],
			metadata: await probeVideo(`file://${source}`),
		});

		tempFiles.push(editedFile.path);

		const edited = readPictureAndSound(editedFile.path);
		expect(edited.brightnessAt(0.5)).toBeLessThan(30);
		expect(edited.brightnessAt(1.5)).toBeGreaterThan(60);
		expect(edited.beep).toBeCloseTo(2, 1);
		expect(Math.abs(edited.flash - edited.beep)).toBeLessThan(0.1);

		await editedFile.cleanup();
	});

	test("counts frames the same wherever the kept part starts", () => {
		const filterFor = (end: number, fps: number) =>
			buildTranscodeEditArgs(
				"in.mp4",
				[{ start: 1, end }],
				"out.mp4",
				false,
				fps,
			);

		expect(filterFor(1.15, 30)).toEqual(
			expect.arrayContaining([expect.stringContaining("trim=end_frame=5[")]),
		);
		expect(filterFor(1.58, 25)).toEqual(
			expect.arrayContaining([expect.stringContaining("trim=end_frame=15[")]),
		);
		expect(filterFor(2.814, 23.98)).toEqual(
			expect.arrayContaining([expect.stringContaining("trim=end_frame=43[")]),
		);
	});

	test("keeps a picture for a cut shorter than one frame of the source", async () => {
		const source = join(tmpdir(), `cap-slow-screen-${randomUUID()}.mp4`);
		tempFiles.push(source);
		execFileSync("ffmpeg", [
			...["-v", "error", "-f", "lavfi", "-i", "testsrc=s=64x64:r=1:d=6"],
			...["-c:v", "libx264", source],
		]);

		const editedFile = await renderEditedVideo({
			inputPath: source,
			keepRanges: [{ start: 3.2, end: 3.3 }],
			metadata: await probeVideo(`file://${source}`),
		});

		tempFiles.push(editedFile.path);

		const edited = await probeVideo(`file://${editedFile.path}`);
		expect(edited.width).toBe(64);

		await editedFile.cleanup();
	});
});
