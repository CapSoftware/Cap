import { afterAll, beforeAll, describe, expect, spyOn, test } from "bun:test";
import { execFileSync } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
	checkHasAudioTrack,
	extractAudio,
	extractAudioStream,
	getActiveProcessCount,
	SPEECH_AUDIO_OPTIONS,
} from "../../lib/media-audio";
import * as subprocess from "../../lib/subprocess";

const previousStreamingHosts = process.env.MEDIA_SERVER_STREAMING_HOSTS;
beforeAll(() => {
	process.env.MEDIA_SERVER_STREAMING_HOSTS = "127.0.0.1,localhost";
});
afterAll(() => {
	if (previousStreamingHosts === undefined)
		delete process.env.MEDIA_SERVER_STREAMING_HOSTS;
	else process.env.MEDIA_SERVER_STREAMING_HOSTS = previousStreamingHosts;
});

const FIXTURES_DIR = join(import.meta.dir, "..", "fixtures");
const TEST_VIDEO_WITH_AUDIO = `file://${join(FIXTURES_DIR, "test-with-audio.mp4")}`;
const TEST_VIDEO_NO_AUDIO = `file://${join(FIXTURES_DIR, "test-no-audio.mp4")}`;

async function createHlsFixture(): Promise<string> {
	const dirPath = await mkdtemp(join(tmpdir(), "cap-audio-hls-"));
	const proc = Bun.spawn({
		cmd: [
			"ffmpeg",
			"-hide_banner",
			"-loglevel",
			"error",
			"-y",
			"-i",
			join(FIXTURES_DIR, "test-with-audio.mp4"),
			"-c",
			"copy",
			"-hls_time",
			"0.25",
			"-hls_list_size",
			"0",
			"-hls_segment_filename",
			join(dirPath, "segment-%03d.ts"),
			join(dirPath, "manifest.m3u8"),
		],
		stdout: "ignore",
		stderr: "pipe",
	});
	const [stderr, exitCode] = await Promise.all([
		new Response(proc.stderr).text(),
		proc.exited,
	]);
	if (exitCode !== 0) {
		await rm(dirPath, { recursive: true, force: true });
		throw new Error(`Failed to create HLS fixture: ${stderr}`);
	}
	return dirPath;
}

async function readStream(stream: ReadableStream<Uint8Array>) {
	const reader = stream.getReader();
	const chunks: Uint8Array[] = [];
	let totalBytes = 0;

	try {
		while (true) {
			const { done, value } = await reader.read();
			if (done) break;
			chunks.push(value);
			totalBytes += value.length;
		}
	} finally {
		reader.releaseLock();
	}

	const output = new Uint8Array(totalBytes);
	let offset = 0;
	for (const chunk of chunks) {
		output.set(chunk, offset);
		offset += chunk.length;
	}

	return output;
}

async function waitForAudioOperations(expectedCount: number) {
	const startedAt = Date.now();
	while (Date.now() - startedAt < 5000) {
		if (getActiveProcessCount() === expectedCount) return;
		await Bun.sleep(50);
	}
	throw new Error(
		`Expected ${expectedCount} active audio operations, got ${getActiveProcessCount()}`,
	);
}

function probeAudioStream(data: Uint8Array) {
	const output = execFileSync(
		"ffprobe",
		[
			"-v",
			"error",
			"-select_streams",
			"a:0",
			"-show_entries",
			"stream=channels,sample_rate,bit_rate",
			"-of",
			"json",
			"-i",
			"pipe:0",
		],
		{ input: data },
	);
	return (
		JSON.parse(output.toString()) as {
			streams: { channels: number; sample_rate: string; bit_rate: string }[];
		}
	).streams[0];
}

function expectMp3(data: Uint8Array) {
	expect(data.length).toBeGreaterThan(0);
	const hasId3Tag = data[0] === 0x49 && data[1] === 0x44 && data[2] === 0x33;
	const hasMpegSync = data[0] === 0xff && (data[1] & 0xe0) === 0xe0;
	expect(hasId3Tag || hasMpegSync).toBe(true);
}

describe("mediaAudio integration tests", () => {
	describe("checkHasAudioTrack", () => {
		test("detects audio track in video with audio", async () => {
			const hasAudio = await checkHasAudioTrack(TEST_VIDEO_WITH_AUDIO);
			expect(hasAudio).toBe(true);
		});

		test("detects no audio track in video without audio", async () => {
			const hasAudio = await checkHasAudioTrack(TEST_VIDEO_NO_AUDIO);
			expect(hasAudio).toBe(false);
		});

		test.each([
			[90, true],
			[-90, true],
			[180, true],
			[90, false],
		] as const)(
			"detects audio with display rotation %i and audio=%s",
			async (rotation, hasAudio) => {
				const dirPath = await mkdtemp(join(tmpdir(), "cap-audio-rotation-"));
				const outputPath = join(dirPath, "rotated.mp4");
				try {
					const proc = Bun.spawn({
						cmd: [
							"ffmpeg",
							"-v",
							"error",
							"-display_rotation",
							String(rotation),
							"-i",
							hasAudio ? TEST_VIDEO_WITH_AUDIO : TEST_VIDEO_NO_AUDIO,
							"-c",
							"copy",
							outputPath,
						],
						stdout: "ignore",
						stderr: "pipe",
					});
					const [stderr, exitCode] = await Promise.all([
						new Response(proc.stderr).text(),
						proc.exited,
					]);
					expect(stderr).toBe("");
					expect(exitCode).toBe(0);
					expect(await checkHasAudioTrack(`file://${outputPath}`)).toBe(
						hasAudio,
					);
				} finally {
					await rm(dirPath, { recursive: true, force: true });
				}
			},
		);

		test("inherits signed queries for relative HLS segments", async () => {
			const dirPath = await createHlsFixture();
			const requests: string[] = [];
			const server = Bun.serve({
				port: 0,
				fetch(request) {
					const url = new URL(request.url);
					requests.push(`${url.pathname}${url.search}`);
					if (
						url.pathname !== "/manifest.m3u8" &&
						url.searchParams.get("token") !== "signed"
					) {
						return new Response("Forbidden", { status: 403 });
					}
					return new Response(Bun.file(join(dirPath, url.pathname.slice(1))));
				},
			});

			try {
				const hasAudio = await checkHasAudioTrack(
					`${server.url}manifest.m3u8?token=signed`,
				);
				expect(hasAudio).toBe(true);
				expect(requests).toContain("/segment-000.ts?token=signed");
			} finally {
				await server.stop(true);
				await rm(dirPath, { recursive: true, force: true });
			}
		});

		test("reads audio-only inputs without leaking an operation", async () => {
			const beforeCount = getActiveProcessCount();
			const dirPath = await mkdtemp(join(tmpdir(), "cap-audio-only-"));
			const outputPath = join(dirPath, "audio.mp3");
			try {
				await Bun.write(outputPath, await extractAudio(TEST_VIDEO_WITH_AUDIO));
				expect(await checkHasAudioTrack(`file://${outputPath}`)).toBe(true);
				await waitForAudioOperations(beforeCount);
			} finally {
				await rm(dirPath, { recursive: true, force: true });
			}
		});

		test("contains upstream failures without leaking the active operation", async () => {
			const beforeCount = getActiveProcessCount();
			const server = Bun.serve({
				port: 0,
				fetch: () => new Response("Unavailable", { status: 503 }),
			});

			try {
				await expect(
					checkHasAudioTrack(`${server.url}video.mp4`),
				).rejects.toThrow("FFprobe exited");
				await waitForAudioOperations(beforeCount);
			} finally {
				await server.stop(true);
			}
		});
	});

	describe("extractAudio", () => {
		test("extracts audio from video with audio track", async () => {
			const audioData = await extractAudio(TEST_VIDEO_WITH_AUDIO);

			expect(audioData).toBeInstanceOf(Uint8Array);
			expectMp3(audioData);
		});

		test("extracts smaller mono audio with the speech options", async () => {
			const SOURCE_SAMPLE_RATE = 48_000;
			const dirPath = await mkdtemp(join(tmpdir(), "cap-audio-stereo-"));
			try {
				const stereoPath = join(dirPath, "stereo.m4a");
				execFileSync("ffmpeg", [
					"-v",
					"error",
					"-f",
					"lavfi",
					"-i",
					`sine=frequency=440:duration=2:sample_rate=${SOURCE_SAMPLE_RATE}`,
					"-ac",
					"2",
					"-c:a",
					"aac",
					stereoPath,
				]);
				const defaultAudio = await extractAudio(`file://${stereoPath}`);
				const speechAudio = await extractAudio(
					`file://${stereoPath}`,
					SPEECH_AUDIO_OPTIONS,
				);

				expect(probeAudioStream(defaultAudio)).toEqual({
					channels: 2,
					sample_rate: String(SOURCE_SAMPLE_RATE),
					bit_rate: "128000",
				});
				expectMp3(speechAudio);
				expect(probeAudioStream(speechAudio)).toEqual({
					channels: 1,
					sample_rate: String(SOURCE_SAMPLE_RATE),
					bit_rate: "64000",
				});
				expect(speechAudio.length).toBeLessThan(defaultAudio.length);
			} finally {
				await rm(dirPath, { recursive: true, force: true });
			}
		});

		test("throws error for video without audio track", async () => {
			await expect(extractAudio(TEST_VIDEO_NO_AUDIO)).rejects.toThrow();
		});
	});

	describe("extractAudioStream", () => {
		test("preserves queued audio when the reader pauses before EOF", async () => {
			const expected = await extractAudio(TEST_VIDEO_WITH_AUDIO);
			const { stream, cleanup } = extractAudioStream(TEST_VIDEO_WITH_AUDIO);
			const reader = stream.getReader();
			const chunks: Uint8Array[] = [];
			try {
				while (true) {
					const { done, value } = await reader.read();
					if (done) break;
					chunks.push(value);
					await Bun.sleep(50);
				}
				expect(Buffer.concat(chunks).equals(expected)).toBe(true);
			} finally {
				reader.releaseLock();
				cleanup();
			}
		});

		test("drains all encoded bytes when the consumer waits for FFmpeg to exit", async () => {
			const expected = await extractAudio(TEST_VIDEO_WITH_AUDIO);
			const registration = spyOn(subprocess, "registerSubprocess");
			const { stream, cleanup } = extractAudioStream(TEST_VIDEO_WITH_AUDIO);
			try {
				const proc = registration.mock.calls[0][0];
				expect(await proc.exited).toBe(0);
				const actual = await readStream(stream);
				expect(actual.byteLength).toBe(expected.byteLength);
				expect(Buffer.from(actual).equals(expected)).toBe(true);
			} finally {
				cleanup();
				registration.mockRestore();
			}
		});

		test("errors the stream when FFmpeg cannot extract audio", async () => {
			const beforeCount = getActiveProcessCount();
			const { stream, cleanup } = extractAudioStream(TEST_VIDEO_NO_AUDIO);
			try {
				await expect(readStream(stream)).rejects.toThrow("FFmpeg exited");
				await waitForAudioOperations(beforeCount);
			} finally {
				cleanup();
			}
		});

		test("errors the stream and terminates FFmpeg at the deadline", async () => {
			const beforeCount = getActiveProcessCount();
			const registration = spyOn(subprocess, "registerSubprocess");
			const { stream, cleanup } = extractAudioStream(TEST_VIDEO_WITH_AUDIO, {
				timeoutMs: 1,
			});
			try {
				await expect(readStream(stream)).rejects.toThrow("timed out");
				const proc = registration.mock.calls[0][0];
				expect(await proc.exited).not.toBe(0);
				await waitForAudioOperations(beforeCount);
			} finally {
				cleanup();
				registration.mockRestore();
			}
		});

		test("streams real mp3 data and cleans up its operation", async () => {
			const beforeCount = getActiveProcessCount();
			const { stream } = extractAudioStream(TEST_VIDEO_WITH_AUDIO);

			const audioData = await readStream(stream);

			expectMp3(audioData);
			await waitForAudioOperations(beforeCount);
		});

		test("cleans up when a real stream is cancelled", async () => {
			const beforeCount = getActiveProcessCount();
			const { stream } = extractAudioStream(TEST_VIDEO_WITH_AUDIO);

			await stream.cancel();

			await waitForAudioOperations(beforeCount);
		});
	});
});
