import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import {
	existsSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	statSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { withTimeout } from "../../lib/media-common";
import { probeVideo } from "../../lib/media-probe";
import {
	avc3HeaderCoveringStream,
	readAvcParameterSets,
} from "../../lib/media-probe-read";
import {
	buildStreamingDownloadFfmpegArgs,
	copyFileToMp4,
	estimateMaterializedStreamingDurationSeconds,
	generatePreviewGif,
	generateThumbnail,
	getFfmpegHlsCapabilities,
	materializeHlsPlaylist,
	materializeMpdAsHlsPlaylist,
	materializeMpdManifest,
	materializeStreamingInput,
	muxMediaTracksToMp4,
	normalizeVideoInputExtension,
	parseFfmpegHlsCapabilities,
	pickMobileSafeH264Level,
	processVideo,
	repairContainer,
	uploadFileToS3,
	uploadFileToStorage,
	uploadToS3,
	writeDashRepresentationPlaylist,
} from "../../lib/media-video";
import { ensureTempDir, getTempDir } from "../../lib/temp-files";

const previousStreamingHosts = process.env.MEDIA_SERVER_STREAMING_HOSTS;
beforeAll(() => {
	process.env.MEDIA_SERVER_STREAMING_HOSTS = "127.0.0.1,localhost,cdn.example";
});
afterAll(() => {
	if (previousStreamingHosts === undefined)
		delete process.env.MEDIA_SERVER_STREAMING_HOSTS;
	else process.env.MEDIA_SERVER_STREAMING_HOSTS = previousStreamingHosts;
});

const FIXTURES_DIR = join(import.meta.dir, "..", "fixtures");
const TEST_VIDEO_WITH_AUDIO = join(FIXTURES_DIR, "test-with-audio.mp4");

const tempFiles: string[] = [];

async function expectRejected(promise: Promise<unknown>): Promise<void> {
	let rejected = false;
	try {
		await promise;
	} catch {
		rejected = true;
	}
	expect(rejected).toBe(true);
}

function readH264Level(filePath: string): number {
	const output = execFileSync("ffprobe", [
		"-hide_banner",
		"-v",
		"error",
		"-select_streams",
		"v:0",
		"-show_entries",
		"stream=level",
		"-of",
		"default=noprint_wrappers=1:nokey=1",
		filePath,
	])
		.toString()
		.trim();

	return Number.parseInt(output, 10);
}

function readVideoPixelFormat(filePath: string): string {
	return execFileSync("ffprobe", [
		"-hide_banner",
		"-v",
		"error",
		"-select_streams",
		"v:0",
		"-show_entries",
		"stream=pix_fmt",
		"-of",
		"default=noprint_wrappers=1:nokey=1",
		filePath,
	])
		.toString()
		.trim();
}

function readDecodedStreamHash(filePath: string, stream: "v" | "a") {
	return execFileSync("ffmpeg", [
		"-hide_banner",
		"-v",
		"error",
		"-i",
		filePath,
		"-map",
		`0:${stream}:0`,
		"-f",
		"hash",
		"-hash",
		"sha256",
		"-",
	])
		.toString()
		.trim();
}

afterAll(() => {
	for (const file of tempFiles) {
		if (existsSync(file)) {
			rmSync(file);
		}
	}
});

describe("recording upload cancellation", () => {
	test.each(["jpeg", "gif"])(
		"stops an in-flight %s PUT without retrying",
		async (asset) => {
			const originalFetch = globalThis.fetch;
			const controller = new AbortController();
			const reason = new Error("Recording worker lease expired");
			let attempts = 0;
			let ready: (() => void) | undefined;
			const started = new Promise<void>((resolve) => {
				ready = resolve;
			});
			globalThis.fetch = (async (_input, init) => {
				attempts++;
				const signal = init?.signal;
				if (!signal) throw new Error("Missing upload signal");
				return await new Promise<Response>((_resolve, reject) => {
					signal.addEventListener("abort", () => reject(signal.reason), {
						once: true,
					});
					ready?.();
				});
			}) as typeof fetch;
			try {
				const upload =
					asset === "jpeg"
						? uploadToS3(
								new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
								"https://storage.example/screenshot.jpg",
								"image/jpeg",
								controller.signal,
							)
						: uploadFileToS3(
								TEST_VIDEO_WITH_AUDIO,
								"https://storage.example/preview.gif",
								"image/gif",
								controller.signal,
							);
				const outcome = upload.catch((error: unknown) => error);
				await started;
				controller.abort(reason);
				expect(await outcome).toBe(reason);
				expect(attempts).toBe(1);
			} finally {
				controller.abort();
				globalThis.fetch = originalFetch;
			}
		},
	);

	test.each(["network", "server"])(
		"interrupts %s retry backoff before another asset PUT",
		async (failure) => {
			const originalFetch = globalThis.fetch;
			const controller = new AbortController();
			let attempts = 0;
			globalThis.fetch = (async (_input, _init) => {
				attempts++;
				if (failure === "network") throw new Error("Connection reset");
				return new Response(null, { status: 503 });
			}) as typeof fetch;
			try {
				const outcome = uploadToS3(
					new Uint8Array([1, 2, 3]),
					"https://storage.example/screenshot.jpg",
					"image/jpeg",
					controller.signal,
				).catch((error: unknown) => error);
				await Bun.sleep(25);
				expect(attempts).toBe(1);
				controller.abort(new Error("Recording worker lease expired"));
				expect(await withTimeout(outcome, 100)).toBeInstanceOf(Error);
				expect(attempts).toBe(1);
			} finally {
				controller.abort();
				globalThis.fetch = originalFetch;
			}
		},
	);

	test("uploads only the selected thumbnail bytes from a shared slab", async () => {
		const originalFetch = globalThis.fetch;
		const slab = new Uint8Array([11, 12, 0xff, 0xd8, 0xff, 0xd9, 13, 14]);
		let attempts = 0;
		globalThis.fetch = (async (_input, init) => {
			attempts++;
			const headers = new Headers(init?.headers);
			expect(headers.get("Content-Length")).toBe("4");
			expect(headers.get("Content-Type")).toBe("image/jpeg");
			expect(init?.body).toBeInstanceOf(Blob);
			const bytes = await new Response(init?.body).bytes();
			expect([...bytes]).toEqual([0xff, 0xd8, 0xff, 0xd9]);
			return new Response(null);
		}) as typeof fetch;
		try {
			await uploadToS3(
				slab.subarray(2, 6),
				"https://storage.example/screenshot.jpg",
				"image/jpeg",
			);
			expect(attempts).toBe(1);
		} finally {
			globalThis.fetch = originalFetch;
		}
	});

	test.each(["put", "sign-part", "part", "complete", "complete-body"])(
		"stops %s without retrying and gives multipart cleanup an independent signal",
		async (blockedStage) => {
			const originalFetch = globalThis.fetch;
			const controller = new AbortController();
			const calls: string[] = [];
			let ready: () => void = () => undefined;
			const started = new Promise<void>((resolve) => {
				ready = resolve;
			});
			let cancelledBodies = 0;
			globalThis.fetch = (async (input, init) => {
				const stage = String(input).split("/").at(-1) ?? "";
				calls.push(stage);
				const signal = init?.signal;
				if (!signal) throw new Error("Upload request has no deadline signal");
				if (stage === "complete" && blockedStage === "complete-body") {
					return new Response(
						new ReadableStream({
							start(stream) {
								signal.addEventListener(
									"abort",
									() => stream.error(signal.reason),
									{
										once: true,
									},
								);
								ready();
							},
						}),
					);
				}
				if (stage === blockedStage) {
					return new Promise<Response>((_resolve, reject) => {
						signal.addEventListener("abort", () => reject(signal.reason), {
							once: true,
						});
						ready();
					});
				}
				if (stage === "sign-part")
					return Response.json({ url: "https://storage.example/part" });
				if (stage !== "part" && stage !== "abort")
					throw new Error(`Unexpected upload request: ${stage}`);
				if (stage === "abort") expect(signal.aborted).toBe(false);
				return new Response(
					new ReadableStream({
						cancel() {
							cancelledBodies++;
						},
					}),
					{ headers: { ETag: '"part-identity"' } },
				);
			}) as typeof fetch;
			try {
				const rejected = expectRejected(
					uploadFileToStorage(
						TEST_VIDEO_WITH_AUDIO,
						blockedStage === "put"
							? { type: "put", url: "https://storage.example/put" }
							: {
									type: "multipart",
									videoId: "recording",
									key: "candidate.mp4",
									uploadId: "upload-id",
									partSize: 5 * 1024 * 1024,
									signPartUrl: "https://storage.example/sign-part",
									completeUrl: "https://storage.example/complete",
									abortUrl: "https://storage.example/abort",
								},
						"video/mp4",
						controller.signal,
					),
				);
				await started;
				controller.abort(new Error("Recording processing deadline expired"));
				await rejected;
				const finalStage =
					blockedStage === "complete-body" ? "complete" : blockedStage;
				const expected =
					blockedStage === "put"
						? ["put"]
						: ["sign-part", "part", "complete"].slice(
								0,
								["sign-part", "part", "complete"].indexOf(finalStage) + 1,
							);
				if (blockedStage !== "put") expected.push("abort");
				expect(calls).toEqual(expected);
				expect(cancelledBodies).toBe(
					blockedStage === "put" ? 0 : finalStage === "complete" ? 2 : 1,
				);
			} finally {
				controller.abort();
				globalThis.fetch = originalFetch;
			}
		},
	);
});

describe("generateThumbnail integration tests", () => {
	test("uses the first frame when a sparse video has no frame after the thumbnail seek", async () => {
		const directory = mkdtempSync(join(tmpdir(), "cap-sparse-thumbnail-"));
		const input = join(directory, "single-frame.mp4");
		try {
			execFileSync("ffmpeg", [
				"-v",
				"error",
				"-f",
				"lavfi",
				"-i",
				"color=c=blue:s=160x120:r=1/2",
				"-frames:v",
				"1",
				"-c:v",
				"libx264",
				"-pix_fmt",
				"yuv420p",
				input,
			]);
			const thumbnail = await generateThumbnail(input, 2);
			expect(thumbnail.length).toBeGreaterThan(0);
			expect([...thumbnail.subarray(0, 2)]).toEqual([0xff, 0xd8]);
		} finally {
			rmSync(directory, { recursive: true, force: true });
		}
	});

	test("joins an in-flight thumbnail decoder when its worker is cancelled", async () => {
		let ready: (() => void) | undefined;
		const started = new Promise<void>((resolve) => {
			ready = resolve;
		});
		const bytes = readFileSync(TEST_VIDEO_WITH_AUDIO);
		const server = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			fetch() {
				ready?.();
				return new Response(
					new ReadableStream({
						start(stream) {
							stream.enqueue(bytes.subarray(0, 32));
						},
					}),
					{ headers: { "Content-Type": "video/mp4" } },
				);
			},
		});
		const controller = new AbortController();
		const name = `${crypto.randomUUID()}.mp4`;
		const input = `http://127.0.0.1:${server.port}/${name}`;
		const reason = new Error("Recording worker lease expired");
		const outcome = generateThumbnail(input, 5, {}, controller.signal).catch(
			(error: unknown) => error,
		);
		try {
			await withTimeout(started, 5_000);
			const commands =
				process.platform === "linux"
					? readdirSync("/proc")
							.filter((entry) => /^\d+$/.test(entry))
							.map((pid) => {
								try {
									return `${pid} ${readFileSync(`/proc/${pid}/cmdline`, "utf8")}`;
								} catch (error) {
									if (
										error instanceof Error &&
										"code" in error &&
										(error.code === "ENOENT" || error.code === "ESRCH")
									)
										return "";
									throw error;
								}
							})
					: execFileSync("ps", ["-axo", "pid=,command="])
							.toString()
							.split("\n");
			const pids = commands
				.filter(
					(command) => command.includes("ffmpeg") && command.includes(name),
				)
				.map((command) => Number.parseInt(command.trim(), 10));
			expect(pids).toHaveLength(1);
			controller.abort(reason);
			expect(await withTimeout(outcome, 7_000)).toBe(reason);
			for (const pid of pids) expect(() => process.kill(pid, 0)).toThrow();
		} finally {
			controller.abort(reason);
			await server.stop(true);
			await outcome;
		}
	}, 15_000);

	test("rejects an already cancelled thumbnail without opening its source", async () => {
		const controller = new AbortController();
		const reason = new Error("Recording worker lease expired");
		controller.abort(reason);
		const outcome = await generateThumbnail(
			"/nonexistent/path/to/video.mp4",
			5,
			{},
			controller.signal,
		).catch((error: unknown) => error);
		expect(outcome).toBe(reason);
	});

	test("generates JPEG thumbnail from video", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);
		const thumbnailData = await generateThumbnail(
			TEST_VIDEO_WITH_AUDIO,
			metadata.duration,
		);

		expect(thumbnailData).toBeInstanceOf(Uint8Array);
		expect(thumbnailData.length).toBeGreaterThan(0);

		expect(thumbnailData[0]).toBe(0xff);
		expect(thumbnailData[1]).toBe(0xd8);
	});

	test("generates thumbnail at specific timestamp", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);
		const thumbnailData = await generateThumbnail(
			TEST_VIDEO_WITH_AUDIO,
			metadata.duration,
			{ timestamp: 0.1 },
		);

		expect(thumbnailData).toBeInstanceOf(Uint8Array);
		expect(thumbnailData.length).toBeGreaterThan(0);
	});

	test("generates thumbnail with custom dimensions", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);
		const thumbnailData = await generateThumbnail(
			TEST_VIDEO_WITH_AUDIO,
			metadata.duration,
			{ width: 320, height: 180 },
		);

		expect(thumbnailData).toBeInstanceOf(Uint8Array);
		expect(thumbnailData.length).toBeGreaterThan(0);
	});

	test("generates thumbnail with custom quality", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);

		const highQuality = await generateThumbnail(
			TEST_VIDEO_WITH_AUDIO,
			metadata.duration,
			{ quality: 95 },
		);

		const lowQuality = await generateThumbnail(
			TEST_VIDEO_WITH_AUDIO,
			metadata.duration,
			{ quality: 10 },
		);

		expect(highQuality.length).toBeGreaterThanOrEqual(lowQuality.length);
	});

	test("throws error for non-existent video", async () => {
		await expectRejected(
			generateThumbnail("/nonexistent/path/to/video.mp4", 10),
		);
	});
});

describe("generatePreviewGif integration tests", () => {
	test("generates small GIF preview from video", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);
		const preview = await generatePreviewGif(
			TEST_VIDEO_WITH_AUDIO,
			metadata.duration,
			{ maxBytes: 100_000 },
		);

		try {
			const previewData = readFileSync(preview.path);

			expect(previewData.length).toBeGreaterThan(0);
			expect(previewData.length).toBeLessThanOrEqual(100_000);
			expect(previewData.subarray(0, 3).toString()).toBe("GIF");
		} finally {
			await preview.cleanup();
		}
	});

	test("rejects GIF previews over the size budget", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);

		await expect(
			generatePreviewGif(TEST_VIDEO_WITH_AUDIO, metadata.duration, {
				maxBytes: 1,
			}),
		).rejects.toThrow("Preview GIF exceeds size budget");
	});

	test("rejects before spawning when already aborted", async () => {
		const controller = new AbortController();
		controller.abort();

		await expect(
			generatePreviewGif(TEST_VIDEO_WITH_AUDIO, 10, {}, controller.signal),
		).rejects.toThrow("Preview GIF generation aborted");
	});

	test.each([
		["untagged BT.709", "bt709", "unknown", "unknown"],
		["tagged BT.709", "bt709", "bt709", "tv"],
		["tagged BT.601", "bt601", "smpte170m", "tv"],
	])(
		"keeps colours accurate for %s video",
		async (label, matrix, tag, range) => {
			const orange = [224, 122, 48];
			await ensureTempDir();
			const input = join(
				getTempDir(),
				`gif-colour-${label.replace(/\W+/g, "-")}-${Date.now()}.mp4`,
			);
			tempFiles.push(input);
			execFileSync("ffmpeg", [
				"-hide_banner",
				"-v",
				"error",
				"-f",
				"lavfi",
				"-i",
				"color=c=0xE07A30:s=320x180:r=10:d=3",
				"-vf",
				`scale=out_color_matrix=${matrix}:out_range=tv,format=yuv420p,setparams=colorspace=${tag}:color_primaries=${tag}:color_trc=${tag}:range=${range}`,
				"-c:v",
				"libx264",
				"-qp",
				"0",
				"-y",
				input,
			]);

			const preview = await generatePreviewGif(input, 3, { startTime: 0 });
			try {
				const pixel = execFileSync("ffmpeg", [
					"-hide_banner",
					"-v",
					"error",
					"-i",
					preview.path,
					"-frames:v",
					"1",
					"-vf",
					"crop=1:1:80:45",
					"-f",
					"rawvideo",
					"-pix_fmt",
					"rgb24",
					"-",
				]);
				for (const [index, channel] of orange.entries()) {
					expect(Math.abs((pixel[index] ?? 0) - channel)).toBeLessThanOrEqual(
						8,
					);
				}
			} finally {
				await preview.cleanup();
			}
		},
	);
});

describe("processVideo integration tests", () => {
	test.each([false, true])(
		"rejects cancelled video processing with remuxOnly=%s",
		async (remuxOnly) => {
			const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);
			const controller = new AbortController();
			const reason = new Error("Recording worker lease expired");
			controller.abort(reason);
			const outcome = await processVideo(
				TEST_VIDEO_WITH_AUDIO,
				metadata,
				{ remuxOnly },
				undefined,
				controller.signal,
			).then(
				(output) => {
					tempFiles.push(output.path);
					return output;
				},
				(error: unknown) => error,
			);
			expect(outcome).toBe(reason);
		},
	);

	test("rejects cancellation during video processing setup", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);
		const controller = new AbortController();
		const reason = new Error("Recording worker lease expired");
		const processing = processVideo(
			TEST_VIDEO_WITH_AUDIO,
			metadata,
			{},
			undefined,
			controller.signal,
		);
		queueMicrotask(() => controller.abort(reason));
		const outcome = await processing.then(
			(output) => {
				tempFiles.push(output.path);
				return output;
			},
			(error: unknown) => error,
		);
		expect(outcome).toBe(reason);
	});

	test("rejects cancellation during video progress and removes the output", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);
		const controller = new AbortController();
		const reason = new Error("Recording worker lease expired");
		await ensureTempDir();
		const existingFiles = new Set(readdirSync(getTempDir()));
		const outcome = await processVideo(
			TEST_VIDEO_WITH_AUDIO,
			metadata,
			{ remuxOnly: true },
			() => controller.abort(reason),
			controller.signal,
		).then(
			(output) => {
				tempFiles.push(output.path);
				return output;
			},
			(error: unknown) => error,
		);
		expect(controller.signal.aborted).toBe(true);
		expect(outcome).toBe(reason);
		expect(
			readdirSync(getTempDir()).filter((name) => !existingFiles.has(name)),
		).toEqual([]);
	});

	test.each(["libvpx", "libvpx-vp9"])(
		"preserves the playable ending of sparse %s screen recordings",
		async (codec) => {
			const directory = mkdtempSync(join(tmpdir(), "sparse-recording-"));
			const inputPath = join(directory, "source.webm");
			try {
				execFileSync("ffmpeg", [
					"-v",
					"error",
					"-y",
					"-f",
					"lavfi",
					"-i",
					"testsrc2=size=160x90:rate=30:duration=8",
					"-vf",
					"select=lt(t\\,1)+gte(t\\,1)*not(mod(n\\,30))",
					"-fps_mode",
					"vfr",
					"-c:v",
					codec,
					"-deadline",
					"realtime",
					"-cpu-used",
					"8",
					inputPath,
				]);
				const metadata = await probeVideo(`file://${inputPath}`);
				const output = await processVideo(inputPath, metadata);
				try {
					const probe = JSON.parse(
						execFileSync("ffprobe", [
							"-v",
							"error",
							"-select_streams",
							"v:0",
							"-show_frames",
							"-show_entries",
							"format=duration:frame=best_effort_timestamp_time",
							"-of",
							"json",
							output.path,
						]).toString(),
					) as {
						format: { duration: string };
						frames: { best_effort_timestamp_time: string }[];
					};
					const lastTimestamp = Number(
						probe.frames.at(-1)?.best_effort_timestamp_time,
					);
					expect(probe.frames).toHaveLength(37);
					expect(lastTimestamp).toBeCloseTo(7, 1);
					expect(Number(probe.format.duration)).toBeGreaterThan(lastTimestamp);
					expect(Number(probe.format.duration)).toBeCloseTo(7 + 1 / 30, 1);
					execFileSync("ffmpeg", [
						"-v",
						"error",
						"-xerror",
						"-i",
						output.path,
						"-f",
						"null",
						"-",
					]);
				} finally {
					await output.cleanup();
				}
			} finally {
				rmSync(directory, { recursive: true, force: true });
			}
		},
	);

	test("retries transient S3 upload failures", async () => {
		const originalFetch = globalThis.fetch;
		let attempts = 0;

		globalThis.fetch = (async () => {
			attempts++;
			if (attempts === 1) {
				const error = new Error(
					"The socket connection was closed unexpectedly.",
				);
				Object.assign(error, { code: "ECONNRESET" });
				throw error;
			}

			return new Response(null, {
				status: 200,
				statusText: "OK",
			});
		}) as unknown as typeof fetch;

		try {
			await uploadToS3(
				new Uint8Array([1, 2, 3, 4]),
				"https://uploads.example/result.mp4",
				"video/mp4",
			);
			expect(attempts).toBe(2);
		} finally {
			globalThis.fetch = originalFetch;
		}
	});

	test("does not retry non-retryable S3 upload failures", async () => {
		const originalFetch = globalThis.fetch;
		let attempts = 0;

		globalThis.fetch = (async () => {
			attempts++;
			return new Response(null, {
				status: 403,
				statusText: "Forbidden",
			});
		}) as unknown as typeof fetch;

		try {
			await expect(
				uploadToS3(
					new Uint8Array([1, 2, 3, 4]),
					"https://uploads.example/result.mp4",
					"video/mp4",
				),
			).rejects.toThrow("Storage upload failed: 403 Forbidden");
			expect(attempts).toBe(1);
		} finally {
			globalThis.fetch = originalFetch;
		}
	});

	test("escapes signed DASH manifest URLs in XML attributes", async () => {
		const originalFetch = globalThis.fetch;
		const manifestDir = mkdtempSync(join(tmpdir(), "cap-mpd-"));

		globalThis.fetch = (async () =>
			new Response(
				'<MPD><Period><AdaptationSet><Representation><SegmentTemplate initialization="init.mp4" media="chunk-$Number$.m4s"/><Initialization sourceURL="escaped.mp4?part=1&amp;token=x"/></Representation></AdaptationSet></Period></MPD>',
				{ status: 200, statusText: "OK" },
			)) as unknown as typeof fetch;

		try {
			const path = await materializeMpdManifest(
				"https://cdn.example/video/manifest.mpd?Policy=a&Signature=b&Key-Pair-Id=c",
				manifestDir,
			);
			const content = readFileSync(path, "utf8");

			expect(content).toContain(
				"init.mp4?Policy=a&amp;Signature=b&amp;Key-Pair-Id=c",
			);
			expect(content).toContain(
				"chunk-$Number$.m4s?Policy=a&amp;Signature=b&amp;Key-Pair-Id=c",
			);
			expect(content).toContain("escaped.mp4?part=1&amp;token=x");
			expect(content).not.toContain("&amp;amp;");
		} finally {
			globalThis.fetch = originalFetch;
			rmSync(manifestDir, { recursive: true, force: true });
		}
	});

	test("materializes signed DASH SegmentTemplate manifests as HLS", async () => {
		const originalFetch = globalThis.fetch;
		const manifestDir = mkdtempSync(join(tmpdir(), "cap-mpd-hls-"));

		globalThis.fetch = (async () =>
			new Response(
				`<MPD mediaPresentationDuration="PT2S">
					<Period>
						<AdaptationSet contentType="video" mimeType="video/mp4" codecs="avc1.4d401f" width="640" height="360">
							<Representation id="v1" bandwidth="800000">
								<SegmentTemplate timescale="1000" duration="1000" initialization="video/init-$RepresentationID$.mp4" media="video/chunk-$Number%05d$.m4s" startNumber="3"/>
							</Representation>
						</AdaptationSet>
						<AdaptationSet contentType="audio" mimeType="audio/mp4" codecs="mp4a.40.2">
							<Representation id="a1" bandwidth="96000">
								<SegmentTemplate timescale="48000" initialization="audio/init.mp4" media="audio/chunk-$Time$.m4s">
									<SegmentTimeline><S t="0" d="48000" r="1"/></SegmentTimeline>
								</SegmentTemplate>
							</Representation>
						</AdaptationSet>
					</Period>
				</MPD>`,
				{ status: 200, statusText: "OK" },
			)) as unknown as typeof fetch;

		try {
			const masterPath = await materializeMpdAsHlsPlaylist(
				"https://cdn.example/video/manifest.mpd?Policy=a&Signature=b",
				manifestDir,
			);
			const master = readFileSync(masterPath, "utf8");
			const mediaMatch = master.match(/#EXT-X-MEDIA:[^\n]+URI="([^"]+)"/);
			const masterLines = master.split("\n");
			const streamIndex = masterLines.findIndex((line) =>
				line.startsWith("#EXT-X-STREAM-INF:"),
			);
			const videoPlaylistPath = masterLines[streamIndex + 1];

			expect(mediaMatch?.[1]).toBeTruthy();
			expect(videoPlaylistPath).toBeTruthy();
			expect(master).toContain('CODECS="avc1.4d401f,mp4a.40.2"');

			const videoPlaylist = readFileSync(videoPlaylistPath ?? "", "utf8");
			const audioPlaylist = readFileSync(mediaMatch?.[1] ?? "", "utf8");

			expect(videoPlaylist).toContain(
				"https://cdn.example/video/video/init-v1.mp4?Policy=a&Signature=b",
			);
			expect(videoPlaylist).toContain(
				"https://cdn.example/video/video/chunk-00003.m4s?Policy=a&Signature=b",
			);
			expect(videoPlaylist).toContain(
				"https://cdn.example/video/video/chunk-00004.m4s?Policy=a&Signature=b",
			);
			expect(audioPlaylist).toContain(
				"https://cdn.example/video/audio/chunk-0.m4s?Policy=a&Signature=b",
			);
			expect(audioPlaylist).toContain(
				"https://cdn.example/video/audio/chunk-48000.m4s?Policy=a&Signature=b",
			);
		} finally {
			globalThis.fetch = originalFetch;
			rmSync(manifestDir, { recursive: true, force: true });
		}
	});

	test("skips the zero-length closing entry Loom adds to DASH timelines", async () => {
		const originalFetch = globalThis.fetch;
		const manifestDir = mkdtempSync(join(tmpdir(), "cap-mpd-zero-"));

		globalThis.fetch = (async () =>
			new Response(
				`<MPD mediaPresentationDuration="PT7.001S">
					<Period id="0">
						<AdaptationSet id="1" contentType="video">
							<Representation id="1" bandwidth="500000" codecs="vp9" mimeType="video/webm" width="1280" height="720">
								<SegmentTemplate timescale="1000000" initialization="loom-video-init.webm" media="loom-video-$Number$.webm" startNumber="0">
									<SegmentTimeline>
										<S t="0" d="3539000"/>
										<S t="3522000" d="3479000"/>
										<S t="7001000" d="0"/>
									</SegmentTimeline>
								</SegmentTemplate>
							</Representation>
						</AdaptationSet>
					</Period>
				</MPD>`,
				{ status: 200, statusText: "OK" },
			)) as unknown as typeof fetch;

		try {
			const masterPath = await materializeMpdAsHlsPlaylist(
				"https://luna.example/id/x/resource/dash/playlist.mpd?Signature=s",
				manifestDir,
			);
			const masterLines = readFileSync(masterPath, "utf8").split("\n");
			const videoPlaylist = readFileSync(
				masterLines[
					masterLines.findIndex((line) =>
						line.startsWith("#EXT-X-STREAM-INF:"),
					) + 1
				] ?? "",
				"utf8",
			);

			expect(videoPlaylist).toContain("loom-video-0.webm?Signature=s");
			expect(videoPlaylist).toContain("loom-video-1.webm?Signature=s");
			expect(videoPlaylist).not.toContain("loom-video-2.webm");
			expect(videoPlaylist.match(/#EXTINF:/g)?.length).toBe(2);
			expect(videoPlaylist).toContain("#EXTINF:3.539000,");
			expect(videoPlaylist).toContain("#EXTINF:3.479000,");
		} finally {
			globalThis.fetch = originalFetch;
			rmSync(manifestDir, { recursive: true, force: true });
		}
	});

	test("falls back to generic DASH manifest materialization for unsupported MPD shapes", async () => {
		const originalFetch = globalThis.fetch;
		const manifestDir = mkdtempSync(join(tmpdir(), "cap-mpd-fallback-"));
		let requests = 0;

		globalThis.fetch = (async () => {
			requests++;
			return new Response(
				`<MPD>
						<Period>
							<AdaptationSet mimeType="video/mp4">
								<Representation id="v1" bandwidth="800000">
									<BaseURL>media/</BaseURL>
									<SegmentList>
										<Initialization sourceURL="init.mp4"/>
										<SegmentURL media="seg-1.m4s"/>
									</SegmentList>
								</Representation>
							</AdaptationSet>
						</Period>
					</MPD>`,
				{ status: 200, statusText: "OK" },
			);
		}) as unknown as typeof fetch;

		try {
			const path = await materializeStreamingInput(
				"https://cdn.example/video/manifest.mpd?Policy=a&Signature=b",
				manifestDir,
			);
			const content = readFileSync(path, "utf8");

			expect(path.endsWith(".mpd")).toBe(true);
			expect(requests).toBe(2);
			expect(content).toContain(
				"https://cdn.example/video/media/?Policy=a&amp;Signature=b",
			);
			expect(content).toContain("seg-1.m4s?Policy=a&amp;Signature=b");
		} finally {
			globalThis.fetch = originalFetch;
			rmSync(manifestDir, { recursive: true, force: true });
		}
	});

	test("does not retry DASH materialization when the manifest fetch fails", async () => {
		const originalFetch = globalThis.fetch;
		const manifestDir = mkdtempSync(join(tmpdir(), "cap-mpd-fetch-fail-"));
		let requests = 0;

		globalThis.fetch = (async () => {
			requests++;
			return new Response("", { status: 403, statusText: "Forbidden" });
		}) as unknown as typeof fetch;

		try {
			await expect(
				materializeStreamingInput(
					"https://cdn.example/video/manifest.mpd?Policy=a&Signature=b",
					manifestDir,
				),
			).rejects.toThrow("Failed to fetch DASH manifest: 403 Forbidden");
			expect(requests).toBe(1);
		} finally {
			globalThis.fetch = originalFetch;
			rmSync(manifestDir, { recursive: true, force: true });
		}
	});

	test("rejects local file references in remote DASH manifests", async () => {
		const originalFetch = globalThis.fetch;
		const manifestDir = mkdtempSync(join(tmpdir(), "cap-mpd-local-file-"));

		globalThis.fetch = (async () =>
			new Response(
				`<MPD>
					<Period>
						<AdaptationSet mimeType="video/mp4">
							<Representation id="v1" bandwidth="800000">
								<BaseURL>file:///etc/</BaseURL>
								<SegmentList>
									<Initialization sourceURL="passwd"/>
								</SegmentList>
							</Representation>
						</AdaptationSet>
					</Period>
				</MPD>`,
				{ status: 200, statusText: "OK" },
			)) as unknown as typeof fetch;

		try {
			await expect(
				materializeStreamingInput(
					"https://cdn.example/video/manifest.mpd",
					manifestDir,
				),
			).rejects.toThrow("Unsupported media resource protocol: file:");
		} finally {
			globalThis.fetch = originalFetch;
			rmSync(manifestDir, { recursive: true, force: true });
		}
	});

	test("materializes signed HLS playlists with inherited query strings", async () => {
		const originalFetch = globalThis.fetch;
		const manifestDir = mkdtempSync(join(tmpdir(), "cap-hls-"));
		const requestedUrls: string[] = [];

		globalThis.fetch = (async (input: RequestInfo | URL) => {
			const url = input instanceof Request ? input.url : input.toString();
			requestedUrls.push(url);

			if (url.includes("/master.m3u8")) {
				return new Response(
					[
						"#EXTM3U",
						"#EXT-X-STREAM-INF:BANDWIDTH=1000000",
						"variant.m3u8",
					].join("\n"),
					{ status: 200, statusText: "OK" },
				);
			}

			if (url.includes("/variant.m3u8")) {
				return new Response(
					[
						"#EXTM3U",
						"#EXT-X-TARGETDURATION:2",
						'#EXT-X-MAP:URI="init.mp4"',
						'#EXT-X-KEY:METHOD=AES-128,URI="key.bin"',
						"#EXTINF:1,",
						"segment-1.ts",
						"#EXTINF:1,",
						"segment-2.ts",
						"#EXT-X-ENDLIST",
					].join("\n"),
					{ status: 200, statusText: "OK" },
				);
			}

			return new Response("not found", {
				status: 404,
				statusText: "Not Found",
			});
		}) as unknown as typeof fetch;

		try {
			const masterPath = await materializeHlsPlaylist(
				"https://cdn.example/video/master.m3u8?Policy=a&Signature=b",
				manifestDir,
			);
			const master = readFileSync(masterPath, "utf8");
			const variantPath = master
				.split("\n")
				.find((line) => line.startsWith(manifestDir));

			expect(requestedUrls).toContain(
				"https://cdn.example/video/variant.m3u8?Policy=a&Signature=b",
			);
			expect(variantPath).toBeTruthy();

			const variant = readFileSync(variantPath ?? "", "utf8");
			expect(variant).toContain(
				'URI="https://cdn.example/video/init.mp4?Policy=a&Signature=b"',
			);
			expect(variant).toContain(
				'URI="https://cdn.example/video/key.bin?Policy=a&Signature=b"',
			);
			expect(variant).toContain(
				"https://cdn.example/video/segment-1.ts?Policy=a&Signature=b",
			);
			expect(variant).toContain(
				"https://cdn.example/video/segment-2.ts?Policy=a&Signature=b",
			);
		} finally {
			globalThis.fetch = originalFetch;
			rmSync(manifestDir, { recursive: true, force: true });
		}
	});

	test("rejects local file references in remote HLS playlists", async () => {
		const originalFetch = globalThis.fetch;
		const manifestDir = mkdtempSync(join(tmpdir(), "cap-hls-local-file-"));

		globalThis.fetch = (async () =>
			new Response(
				["#EXTM3U", "#EXTINF:1.0,", "file:///etc/passwd"].join("\n"),
			)) as unknown as typeof fetch;

		try {
			await expect(
				materializeStreamingInput(
					"https://cdn.example/video/manifest.m3u8",
					manifestDir,
				),
			).rejects.toThrow("Unsupported media resource protocol: file:");
		} finally {
			globalThis.fetch = originalFetch;
			rmSync(manifestDir, { recursive: true, force: true });
		}
	});

	test("waits for async cleanup before rejecting timed out work", async () => {
		let resolveCleanup: (() => void) | undefined;
		let settled = false;
		const cleanupFinished = new Promise<void>((resolve) => {
			resolveCleanup = resolve;
		});

		const timedOutWork = withTimeout(
			new Promise<never>(() => {}),
			1,
			async () => {
				await cleanupFinished;
			},
		);

		void timedOutWork.catch(() => {
			settled = true;
		});

		await Bun.sleep(25);
		expect(settled).toBe(false);

		resolveCleanup?.();

		await expect(timedOutWork).rejects.toThrow("Operation timed out after 1ms");
		expect(settled).toBe(true);
	});

	test("normalizes input extensions", () => {
		expect(normalizeVideoInputExtension(undefined)).toBe(".mp4");
		expect(normalizeVideoInputExtension("webm")).toBe(".webm");
		expect(normalizeVideoInputExtension(".MOV")).toBe(".mov");
	});

	test("processes video and produces valid output", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);

		let lastProgress = 0;
		const progressUpdates: number[] = [];

		const tempFile = await processVideo(
			TEST_VIDEO_WITH_AUDIO,
			metadata,
			{ maxWidth: 640, maxHeight: 360 },
			(progress, _message) => {
				expect(progress).toBeGreaterThanOrEqual(lastProgress);
				progressUpdates.push(progress);
				lastProgress = progress;
			},
		);

		tempFiles.push(tempFile.path);

		expect(existsSync(tempFile.path)).toBe(true);

		const outputMetadata = await probeVideo(`file://${tempFile.path}`);
		expect(outputMetadata.width).toBeLessThanOrEqual(640);
		expect(outputMetadata.height).toBeLessThanOrEqual(360);
		expect(outputMetadata.videoCodec).toBe("h264");

		expect(progressUpdates.length).toBeGreaterThan(0);
		expect(progressUpdates[progressUpdates.length - 1]).toBeGreaterThanOrEqual(
			50,
		);

		await tempFile.cleanup();
		expect(existsSync(tempFile.path)).toBe(false);
	}, 60000);

	test("respects CRF setting", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);

		const highQualityFile = await processVideo(
			TEST_VIDEO_WITH_AUDIO,
			metadata,
			{ crf: 18, maxWidth: 160, maxHeight: 120 },
		);
		tempFiles.push(highQualityFile.path);

		const lowQualityFile = await processVideo(TEST_VIDEO_WITH_AUDIO, metadata, {
			crf: 35,
			maxWidth: 160,
			maxHeight: 120,
		});
		tempFiles.push(lowQualityFile.path);

		const highQualityMetadata = await probeVideo(
			`file://${highQualityFile.path}`,
		);
		const lowQualityMetadata = await probeVideo(
			`file://${lowQualityFile.path}`,
		);

		expect(highQualityMetadata.bitrate).toBeGreaterThanOrEqual(
			lowQualityMetadata.bitrate,
		);

		await highQualityFile.cleanup();
		await lowQualityFile.cleanup();
	}, 120000);

	test("throws error for non-existent video", async () => {
		const fakeMetadata = {
			duration: 10,
			width: 1920,
			height: 1080,
			fps: 30,
			videoCodec: "h264",
			audioCodec: null,
			audioChannels: null,
			sampleRate: null,
			bitrate: 5000000,
			fileSize: 0,
		};

		await expectRejected(
			processVideo("/nonexistent/path/to/video.mp4", fakeMetadata, {}),
		);
	});

	test("remuxes compatible mp4 input into a valid mp4 output", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);
		const tempFile = await processVideo(TEST_VIDEO_WITH_AUDIO, metadata, {
			remuxOnly: true,
		});
		tempFiles.push(tempFile.path);

		const outputMetadata = await probeVideo(`file://${tempFile.path}`);
		expect(outputMetadata.videoCodec).toBe("h264");
		expect(outputMetadata.audioCodec).toBe("aac");

		await tempFile.cleanup();
	}, 120000);

	test("does not recompress compatible mp4 input when no transcode is needed", async () => {
		const metadata = await probeVideo(`file://${TEST_VIDEO_WITH_AUDIO}`);
		const sourceSize = statSync(TEST_VIDEO_WITH_AUDIO).size;
		const tempFile = await processVideo(TEST_VIDEO_WITH_AUDIO, metadata, {
			maxWidth: metadata.width,
			maxHeight: metadata.height,
		});
		tempFiles.push(tempFile.path);

		const outputSize = statSync(tempFile.path).size;
		const outputMetadata = await probeVideo(`file://${tempFile.path}`);

		expect(outputMetadata.videoCodec).toBe("h264");
		expect(outputMetadata.audioCodec).toBe("aac");
		expect(outputSize).toBeGreaterThan(Math.round(sourceSize * 0.75));

		await tempFile.cleanup();
	}, 120000);

	test("re-encodes compatible h264 input when the level is unsafe for mobile", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-high-level-h264-"));
		try {
			const highLevelPath = join(workDir, "high-level.mp4");
			execFileSync("ffmpeg", [
				"-hide_banner",
				"-loglevel",
				"error",
				"-y",
				"-i",
				TEST_VIDEO_WITH_AUDIO,
				"-c:v",
				"libx264",
				"-level:v",
				"6.1",
				"-c:a",
				"copy",
				highLevelPath,
			]);

			const metadata = await probeVideo(`file://${highLevelPath}`);
			const expectedLevel = pickMobileSafeH264Level(metadata, {
				maxWidth: metadata.width,
				maxHeight: metadata.height,
			});

			expect(readH264Level(highLevelPath)).toBeGreaterThan(expectedLevel.value);

			const tempFile = await processVideo(highLevelPath, metadata, {
				maxWidth: metadata.width,
				maxHeight: metadata.height,
			});
			tempFiles.push(tempFile.path);

			expect(readH264Level(tempFile.path)).toBeLessThanOrEqual(
				expectedLevel.value,
			);

			await tempFile.cleanup();
		} finally {
			rmSync(workDir, { recursive: true, force: true });
		}
	}, 120000);

	test("normalizes repeated unsafe h264 parameter sets without recompressing video or audio", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-lossless-h264-level-"));
		try {
			const highLevelPath = join(workDir, "high-level.mp4");
			execFileSync("ffmpeg", [
				"-hide_banner",
				"-loglevel",
				"error",
				"-y",
				"-i",
				TEST_VIDEO_WITH_AUDIO,
				"-c:v",
				"libx264",
				"-level:v",
				"6.2",
				"-x264-params",
				"repeat-headers=1",
				"-c:a",
				"copy",
				highLevelPath,
			]);

			const metadata = await probeVideo(`file://${highLevelPath}`);
			const originalVideoHash = readDecodedStreamHash(highLevelPath, "v");
			const originalAudioHash = readDecodedStreamHash(highLevelPath, "a");
			const expectedLevel = pickMobileSafeH264Level(metadata, {
				maxWidth: metadata.width,
				maxHeight: metadata.height,
			});

			expect(readH264Level(highLevelPath)).toBe(62);

			const tempFile = await processVideo(highLevelPath, metadata, {
				maxWidth: metadata.width,
				maxHeight: metadata.height,
				normalizeH264Level: true,
			});
			tempFiles.push(tempFile.path);

			expect(readH264Level(tempFile.path)).toBe(expectedLevel.value);
			expect(readDecodedStreamHash(tempFile.path, "v")).toBe(originalVideoHash);
			expect(readDecodedStreamHash(tempFile.path, "a")).toBe(originalAudioHash);

			const outputMetadata = await probeVideo(`file://${tempFile.path}`);
			expect(outputMetadata.width).toBe(metadata.width);
			expect(outputMetadata.height).toBe(metadata.height);
			expect(outputMetadata.duration).toBeCloseTo(metadata.duration, 2);

			await tempFile.cleanup();
		} finally {
			rmSync(workDir, { recursive: true, force: true });
		}
	}, 120000);

	test("re-encodes h264 input that is not 8-bit 4:2:0", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-h264-pixel-format-"));
		try {
			for (const source of [
				{ pixelFormat: "yuv444p", level: "3.0" },
				{ pixelFormat: "yuv420p10le", level: "3.0" },
				{ pixelFormat: "yuv444p", level: "6.2" },
			]) {
				const sourcePath = join(
					workDir,
					`${source.pixelFormat}-${source.level}.mp4`,
				);
				execFileSync("ffmpeg", [
					"-hide_banner",
					"-loglevel",
					"error",
					"-y",
					"-i",
					TEST_VIDEO_WITH_AUDIO,
					"-c:v",
					"libx264",
					"-pix_fmt",
					source.pixelFormat,
					"-level:v",
					source.level,
					"-c:a",
					"copy",
					sourcePath,
				]);
				const metadata = await probeVideo(`file://${sourcePath}`);

				const tempFile = await processVideo(sourcePath, metadata, {
					maxWidth: metadata.width,
					maxHeight: metadata.height,
					normalizeH264Level: true,
				});
				tempFiles.push(tempFile.path);

				expect(readVideoPixelFormat(tempFile.path)).toBe("yuv420p");
				const outputMetadata = await probeVideo(`file://${tempFile.path}`);
				expect(outputMetadata.videoCodec).toBe("h264");
				expect(outputMetadata.audioCodec).toBe("aac");

				await tempFile.cleanup();
			}
		} finally {
			rmSync(workDir, { recursive: true, force: true });
		}
	}, 120000);

	test("transcodes raw webm input into a valid mp4 output", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-webm-transcode-"));
		try {
			const rawWebmPath = join(workDir, "input.webm");

			execFileSync("ffmpeg", [
				"-hide_banner",
				"-loglevel",
				"error",
				"-y",
				"-i",
				TEST_VIDEO_WITH_AUDIO,
				"-c:v",
				"libvpx-vp9",
				"-c:a",
				"libopus",
				rawWebmPath,
			]);

			const metadata = await probeVideo(`file://${rawWebmPath}`);
			const tempFile = await processVideo(rawWebmPath, metadata, {});
			tempFiles.push(tempFile.path);

			const outputMetadata = await probeVideo(`file://${tempFile.path}`);
			expect(outputMetadata.videoCodec).toBe("h264");
			expect(outputMetadata.audioCodec).toBe("aac");

			await tempFile.cleanup();
		} finally {
			rmSync(workDir, { recursive: true, force: true });
		}
	}, 120000);

	test("keeps audio in a codec the probe cannot name, as AAC", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-unnamed-audio-"));
		try {
			const losslessPath = join(workDir, "input.mov");
			execFileSync("ffmpeg", [
				"-hide_banner",
				"-loglevel",
				"error",
				"-y",
				"-i",
				TEST_VIDEO_WITH_AUDIO,
				"-c:v",
				"copy",
				"-c:a",
				"alac",
				losslessPath,
			]);

			const metadata = await probeVideo(`file://${losslessPath}`);
			expect(metadata.audioCodec).toBeNull();
			expect(metadata.audioChannels).not.toBeNull();

			for (const options of [{}, { remuxOnly: true }]) {
				const tempFile = await processVideo(losslessPath, metadata, options);
				tempFiles.push(tempFile.path);
				const output = await probeVideo(`file://${tempFile.path}`);
				expect(output.videoCodec).toBe("h264");
				expect(output.audioCodec).toBe("aac");
				expect(output.audioChannels).toBe(metadata.audioChannels);
				await tempFile.cleanup();
			}
		} finally {
			rmSync(workDir, { recursive: true, force: true });
		}
	}, 120000);
});

describe("ffmpeg-backed media utilities integration tests", () => {
	test("estimates streaming duration from local manifests without probing remote segments", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-manifest-duration-"));
		try {
			writeFileSync(
				join(workDir, "video.m3u8"),
				"#EXTM3U\n#EXTINF:10.5,\nvideo-1.ts\n#EXTINF:8.25,\nvideo-2.ts\n",
			);
			writeFileSync(
				join(workDir, "audio.m3u8"),
				"#EXTM3U\n#EXTINF:7.0,\naudio-1.ts\n#EXTINF:8.0,\naudio-2.ts\n",
			);

			expect(await estimateMaterializedStreamingDurationSeconds(workDir)).toBe(
				18.75,
			);
		} finally {
			rmSync(workDir, { recursive: true, force: true });
		}
	});

	test("estimates streaming duration from a DASH presentation attribute", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-mpd-duration-"));
		try {
			writeFileSync(
				join(workDir, "video.mpd"),
				'<MPD mediaPresentationDuration="PT1M30.5S"></MPD>',
			);

			expect(await estimateMaterializedStreamingDurationSeconds(workDir)).toBe(
				90.5,
			);
		} finally {
			rmSync(workDir, { recursive: true, force: true });
		}
	});

	test("uses only legacy HLS options when newer FFmpeg options are unavailable", () => {
		const capabilities = parseFfmpegHlsCapabilities(`
			-allowed_extensions <string>
		`);
		const args = buildStreamingDownloadFfmpegArgs(
			"/tmp/input.m3u8",
			"/tmp/output.mkv",
			capabilities,
		);

		expect(capabilities).toEqual({
			allowedSegmentExtensions: false,
			extensionPicky: false,
		});
		expect(args[args.indexOf("-allowed_extensions") + 1]).toBe("ALL");
		expect(args).not.toContain("-allowed_segment_extensions");
		expect(args).not.toContain("-extension_picky");
	});

	test("adds newer HLS options only when FFmpeg supports them", () => {
		const capabilities = parseFfmpegHlsCapabilities(`
			-allowed_extensions <string>
			-allowed_segment_extensions <string>
			-extension_picky <boolean>
		`);
		const args = buildStreamingDownloadFfmpegArgs(
			"/tmp/input.m3u8",
			"/tmp/output.mkv",
			capabilities,
		);

		expect(args[args.indexOf("-allowed_segment_extensions") + 1]).toBe("ALL");
		expect(args[args.indexOf("-extension_picky") + 1]).toBe("0");
	});

	test("remuxes WebM HLS segments with the installed FFmpeg options", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-webm-hls-"));
		try {
			const segmentPath = join(workDir, "segment.webm");
			const manifestPath = join(workDir, "input.m3u8");
			const outputPath = join(workDir, "output.mkv");

			execFileSync("ffmpeg", [
				"-hide_banner",
				"-loglevel",
				"error",
				"-y",
				"-i",
				TEST_VIDEO_WITH_AUDIO,
				"-t",
				"1",
				"-an",
				"-c:v",
				"libvpx-vp9",
				segmentPath,
			]);
			writeFileSync(
				manifestPath,
				"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\nsegment.webm\n#EXT-X-ENDLIST\n",
			);

			const capabilities = await getFfmpegHlsCapabilities();
			const [command = "ffmpeg", ...args] = buildStreamingDownloadFfmpegArgs(
				manifestPath,
				outputPath,
				capabilities,
			);
			execFileSync(command, args, { stdio: "pipe" });

			const metadata = await probeVideo(`file://${outputPath}`);
			expect(metadata.videoCodec).toBe("vp9");
			expect(metadata.duration).toBeGreaterThan(0);
		} finally {
			rmSync(workDir, { recursive: true, force: true });
		}
	}, 60000);

	test("repairs a real mp4 container into a probeable file", async () => {
		const repairedFile = await repairContainer(TEST_VIDEO_WITH_AUDIO);
		tempFiles.push(repairedFile.path);

		const metadata = await probeVideo(`file://${repairedFile.path}`);
		expect(metadata.videoCodec).toBe("h264");
		expect(metadata.audioCodec).toBe("aac");
		expect(metadata.duration).toBeGreaterThan(0);

		await repairedFile.cleanup();
	}, 60000);

	test("copies a real media file to mp4 through the production remux path", async () => {
		const copiedFile = await copyFileToMp4(TEST_VIDEO_WITH_AUDIO);
		tempFiles.push(copiedFile.path);

		const metadata = await probeVideo(`file://${copiedFile.path}`);
		expect(metadata.videoCodec).toBe("h264");
		expect(metadata.audioCodec).toBe("aac");
		expect(metadata.duration).toBeGreaterThan(0);

		await copiedFile.cleanup();
	}, 60000);

	test("muxes real video and audio tracks into a valid mp4", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-mux-"));
		try {
			const videoOnlyPath = join(workDir, "video-only.mp4");
			const audioOnlyPath = join(workDir, "audio-only.m4a");
			const outputPath = join(workDir, "muxed.mp4");

			execFileSync("ffmpeg", [
				"-hide_banner",
				"-loglevel",
				"error",
				"-y",
				"-i",
				TEST_VIDEO_WITH_AUDIO,
				"-map",
				"0:v:0",
				"-c",
				"copy",
				"-an",
				videoOnlyPath,
			]);
			execFileSync("ffmpeg", [
				"-hide_banner",
				"-loglevel",
				"error",
				"-y",
				"-i",
				TEST_VIDEO_WITH_AUDIO,
				"-map",
				"0:a:0",
				"-c",
				"copy",
				audioOnlyPath,
			]);

			await muxMediaTracksToMp4(videoOnlyPath, audioOnlyPath, outputPath);

			const metadata = await probeVideo(`file://${outputPath}`);
			expect(metadata.videoCodec).toBe("h264");
			expect(metadata.audioCodec).toBe("aac");
			expect(metadata.duration).toBeGreaterThan(0);
		} finally {
			rmSync(workDir, { recursive: true, force: true });
		}
	}, 60000);

	test("muxes a real video-only track without creating an audio stream", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-mux-video-only-"));
		try {
			const videoOnlyPath = join(workDir, "video-only.mp4");
			const outputPath = join(workDir, "muxed-video-only.mp4");

			execFileSync("ffmpeg", [
				"-hide_banner",
				"-loglevel",
				"error",
				"-y",
				"-i",
				TEST_VIDEO_WITH_AUDIO,
				"-map",
				"0:v:0",
				"-c",
				"copy",
				"-an",
				videoOnlyPath,
			]);

			await muxMediaTracksToMp4(videoOnlyPath, null, outputPath);

			const metadata = await probeVideo(`file://${outputPath}`);
			expect(metadata.videoCodec).toBe("h264");
			expect(metadata.audioCodec).toBeNull();
			expect(metadata.duration).toBeGreaterThan(0);
		} finally {
			rmSync(workDir, { recursive: true, force: true });
		}
	}, 60000);
});

describe("DASH segment expansion", () => {
	async function withManifest<T>(
		manifest: string,
		run: (dir: string) => Promise<T>,
	): Promise<T> {
		const originalFetch = globalThis.fetch;
		const dir = mkdtempSync(join(tmpdir(), "cap-mpd-segments-"));
		globalThis.fetch = (async () =>
			new Response(manifest, {
				status: 200,
				statusText: "OK",
			})) as unknown as typeof fetch;
		try {
			return await run(dir);
		} finally {
			globalThis.fetch = originalFetch;
			rmSync(dir, { recursive: true, force: true });
		}
	}

	async function materializeNormalized(url: string, manifest: string) {
		return withManifest(manifest, async (dir) => {
			let master = readFileSync(
				await materializeMpdAsHlsPlaylist(url, dir),
				"utf8",
			);
			const paths = [...master.matchAll(/(\/[^\s"]+\.m3u8)/g)].map(
				(match) => match[1] ?? "",
			);
			const playlists = paths.map((path) => readFileSync(path, "utf8"));
			paths.forEach((path, index) => {
				master = master.replace(path, `playlist-${index}`);
			});
			return { master, playlists };
		});
	}

	const longTemplate = (seconds: number, representations = 1) =>
		`<MPD mediaPresentationDuration="PT${seconds}S"><Period><AdaptationSet mimeType="video/mp4">${Array.from(
			{ length: representations },
			(_, index) =>
				`<Representation id="v${index}" bandwidth="1000000"><SegmentTemplate media="seg-$Number$.m4s" initialization="init.mp4" duration="1" timescale="1"/></Representation>`,
		).join("")}</AdaptationSet></Period></MPD>`;

	test("produces the same playlists for SegmentTemplate durations", async () => {
		const result = await materializeNormalized(
			"https://cdn.example/video/manifest.mpd?Policy=a&Signature=b",
			`<MPD mediaPresentationDuration="PT7.5S">
				<Period>
					<AdaptationSet contentType="video" mimeType="video/mp4" codecs="avc1.4d401f" width="1280" height="720">
						<BaseURL>video/</BaseURL>
						<Representation id="v1" bandwidth="2400000">
							<SegmentTemplate timescale="1000" duration="2000" initialization="init-$RepresentationID$.mp4" media="chunk-$RepresentationID$-$Number%05d$.m4s" startNumber="3"/>
						</Representation>
					</AdaptationSet>
					<AdaptationSet contentType="audio" mimeType="audio/mp4" codecs="mp4a.40.2">
						<Representation id="a1" bandwidth="128000">
							<SegmentTemplate timescale="48000" duration="96000" initialization="audio/init.mp4" media="audio/chunk-$Time$.m4s"/>
						</Representation>
					</AdaptationSet>
				</Period>
			</MPD>`,
		);

		expect(result.master).toBe(
			[
				"#EXTM3U",
				"#EXT-X-VERSION:7",
				'#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="dash-audio",NAME="audio",DEFAULT=YES,AUTOSELECT=YES,URI="playlist-0"',
				'#EXT-X-STREAM-INF:BANDWIDTH=2528000,RESOLUTION=1280x720,CODECS="avc1.4d401f,mp4a.40.2",AUDIO="dash-audio"',
				"playlist-1",
			].join("\n"),
		);
		expect(result.playlists).toEqual([
			[
				"#EXTM3U",
				"#EXT-X-VERSION:7",
				"#EXT-X-PLAYLIST-TYPE:VOD",
				"#EXT-X-TARGETDURATION:2",
				'#EXT-X-MAP:URI="https://cdn.example/video/audio/init.mp4?Policy=a&Signature=b"',
				"#EXTINF:2.000000,",
				"https://cdn.example/video/audio/chunk-0.m4s?Policy=a&Signature=b",
				"#EXTINF:2.000000,",
				"https://cdn.example/video/audio/chunk-96000.m4s?Policy=a&Signature=b",
				"#EXTINF:2.000000,",
				"https://cdn.example/video/audio/chunk-192000.m4s?Policy=a&Signature=b",
				"#EXTINF:1.500000,",
				"https://cdn.example/video/audio/chunk-288000.m4s?Policy=a&Signature=b",
				"#EXT-X-ENDLIST",
			].join("\n"),
			[
				"#EXTM3U",
				"#EXT-X-VERSION:7",
				"#EXT-X-PLAYLIST-TYPE:VOD",
				"#EXT-X-TARGETDURATION:2",
				'#EXT-X-MAP:URI="https://cdn.example/video/video/init-v1.mp4?Policy=a&Signature=b"',
				"#EXTINF:2.000000,",
				"https://cdn.example/video/video/chunk-v1-00003.m4s?Policy=a&Signature=b",
				"#EXTINF:2.000000,",
				"https://cdn.example/video/video/chunk-v1-00004.m4s?Policy=a&Signature=b",
				"#EXTINF:2.000000,",
				"https://cdn.example/video/video/chunk-v1-00005.m4s?Policy=a&Signature=b",
				"#EXTINF:1.500000,",
				"https://cdn.example/video/video/chunk-v1-00006.m4s?Policy=a&Signature=b",
				"#EXT-X-ENDLIST",
			].join("\n"),
		]);
	});

	test("produces the same playlists for SegmentTimeline repeats", async () => {
		const result = await materializeNormalized(
			"https://luna.example/id/x/resource/dash/playlist.mpd?Signature=s",
			`<MPD mediaPresentationDuration="PT12.5S">
				<Period id="0">
					<AdaptationSet id="1" contentType="video" mimeType="video/webm" codecs="vp9" width="1920" height="1080">
						<Representation id="1" bandwidth="900000">
							<SegmentTemplate timescale="1000000" initialization="loom-video-init.webm" media="loom-video-$Number$.webm" startNumber="0">
								<SegmentTimeline>
									<S t="0" d="3539000" r="2"/>
									<S d="1883000"/>
									<S t="12500000" d="0"/>
								</SegmentTimeline>
							</SegmentTemplate>
						</Representation>
					</AdaptationSet>
					<AdaptationSet id="2" contentType="audio" mimeType="audio/webm" codecs="opus">
						<Representation id="2" bandwidth="64000">
							<SegmentTemplate timescale="48000" initialization="loom-audio-init.webm" media="loom-audio-$Time$.webm">
								<SegmentTimeline>
									<S t="0" d="96000" r="-1"/>
								</SegmentTimeline>
							</SegmentTemplate>
						</Representation>
					</AdaptationSet>
				</Period>
			</MPD>`,
		);

		expect(result.master).toBe(
			[
				"#EXTM3U",
				"#EXT-X-VERSION:7",
				'#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="dash-audio",NAME="audio",DEFAULT=YES,AUTOSELECT=YES,URI="playlist-0"',
				'#EXT-X-STREAM-INF:BANDWIDTH=964000,RESOLUTION=1920x1080,CODECS="vp9,opus",AUDIO="dash-audio"',
				"playlist-1",
			].join("\n"),
		);
		const base = "https://luna.example/id/x/resource/dash";
		expect(result.playlists).toEqual([
			[
				"#EXTM3U",
				"#EXT-X-VERSION:7",
				"#EXT-X-PLAYLIST-TYPE:VOD",
				"#EXT-X-TARGETDURATION:2",
				`#EXT-X-MAP:URI="${base}/loom-audio-init.webm?Signature=s"`,
				...[0, 96000, 192000, 288000, 384000, 480000, 576000].flatMap(
					(time) => [
						"#EXTINF:2.000000,",
						`${base}/loom-audio-${time}.webm?Signature=s`,
					],
				),
				"#EXT-X-ENDLIST",
			].join("\n"),
			[
				"#EXTM3U",
				"#EXT-X-VERSION:7",
				"#EXT-X-PLAYLIST-TYPE:VOD",
				"#EXT-X-TARGETDURATION:4",
				`#EXT-X-MAP:URI="${base}/loom-video-init.webm?Signature=s"`,
				"#EXTINF:3.539000,",
				`${base}/loom-video-0.webm?Signature=s`,
				"#EXTINF:3.539000,",
				`${base}/loom-video-1.webm?Signature=s`,
				"#EXTINF:3.539000,",
				`${base}/loom-video-2.webm?Signature=s`,
				"#EXTINF:1.883000,",
				`${base}/loom-video-3.webm?Signature=s`,
				"#EXT-X-ENDLIST",
			].join("\n"),
		]);
	});

	test("keeps every segment of a long manifest under the limit", async () => {
		const { playlists } = await materializeNormalized(
			"https://cdn.example/long/manifest.mpd",
			longTemplate(150_000),
		);

		expect(playlists[0]?.match(/#EXTINF:1\.000000,/g)?.length).toBe(150_000);
		expect(playlists[0]).toContain("#EXT-X-TARGETDURATION:1\n");
		expect(playlists[0]).toContain("https://cdn.example/long/seg-150000.m4s");
	});

	test("writes a representation playlist with a million segments", async () => {
		const dir = mkdtempSync(join(tmpdir(), "cap-mpd-million-"));
		try {
			const segments = Array.from({ length: 1_000_000 }, (_, index) => ({
				duration: index === 0 ? 2.5 : 1,
				url: `https://cdn.example/seg-${index}.m4s`,
			}));
			const playlist = readFileSync(
				await writeDashRepresentationPlaylist(
					dir,
					"https://cdn.example/init.mp4",
					segments,
				),
				"utf8",
			);

			expect(playlist).toContain("#EXT-X-TARGETDURATION:3\n");
			expect(playlist).toContain("https://cdn.example/seg-999999.m4s");
		} finally {
			rmSync(dir, { recursive: true, force: true });
		}
	});

	test("falls back to the generic DASH path when segments exceed the limit", async () => {
		await withManifest(longTemplate(300_000), async (dir) => {
			await expect(
				materializeMpdAsHlsPlaylist(
					"https://cdn.example/long/manifest.mpd",
					dir,
				),
			).rejects.toThrow(/^DASH /);
			const path = await materializeStreamingInput(
				"https://cdn.example/long/manifest.mpd",
				dir,
			);
			expect(path.endsWith(".mpd")).toBe(true);
		});
	});

	test("counts segments across every representation against the limit", async () => {
		await withManifest(longTemplate(80_000, 3), async (dir) => {
			await expect(
				materializeMpdAsHlsPlaylist(
					"https://cdn.example/long/manifest.mpd",
					dir,
				),
			).rejects.toThrow(/^DASH /);
		});
	});

	test("stops a day-long millisecond SegmentTemplate before expanding it", async () => {
		const startedAt = performance.now();
		await withManifest(
			'<MPD mediaPresentationDuration="PT24H"><Period><AdaptationSet mimeType="video/mp4"><Representation id="v" bandwidth="1000000"><SegmentTemplate media="seg-$Number$.m4s" initialization="init.mp4" duration="1" timescale="1000"/></Representation></AdaptationSet></Period></MPD>',
			async (dir) => {
				await expect(
					materializeMpdAsHlsPlaylist(
						"https://cdn.example/day/manifest.mpd",
						dir,
					),
				).rejects.toThrow(/^DASH /);
				const path = await materializeStreamingInput(
					"https://cdn.example/day/manifest.mpd",
					dir,
				);
				expect(path.endsWith(".mpd")).toBe(true);
			},
		);
		expect(performance.now() - startedAt).toBeLessThan(5_000);
	});

	describe("audio-only manifests", () => {
		const audioOnly =
			'<MPD type="static" mediaPresentationDuration="PT0.000S"><Period id="0"><AdaptationSet id="0" contentType="audio"><Representation id="0" bandwidth="128000" codecs="opus" mimeType="audio/webm"><SegmentTemplate timescale="1000000" initialization="a-init.webm" media="a-$Number$.webm" startNumber="0"><SegmentTimeline><S t="0" d="4020000"/><S t="4020000" d="1320000"/></SegmentTimeline></SegmentTemplate></Representation></AdaptationSet></Period></MPD>';
		const url = "https://cdn.example/audio/manifest.mpd?Policy=p";

		test("are refused unless the caller opts in", async () => {
			await withManifest(audioOnly, async (dir) => {
				await expect(materializeMpdAsHlsPlaylist(url, dir)).rejects.toThrow(
					"DASH manifest did not contain a supported video track",
				);
				const path = await materializeStreamingInput(url, dir);
				expect(path.endsWith(".mpd")).toBe(true);
			});
		});

		test("become a single audio variant when the caller opts in", async () => {
			await withManifest(audioOnly, async (dir) => {
				const master = readFileSync(
					await materializeStreamingInput(url, dir, undefined, undefined, {
						allowAudioOnly: true,
					}),
					"utf8",
				);
				expect(master).not.toContain("#EXT-X-MEDIA");
				const variants = master
					.split("\n")
					.filter((line) => line.startsWith("#EXT-X-STREAM-INF:"));
				expect(variants).toEqual([
					'#EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS="opus"',
				]);
				const playlist = readFileSync(
					master.trim().split("\n").at(-1) ?? "",
					"utf8",
				);
				expect(playlist).toContain(
					'#EXT-X-MAP:URI="https://cdn.example/audio/a-init.webm?Policy=p"',
				);
				expect(playlist).toContain("#EXTINF:4.020000,");
				expect(playlist).toContain(
					"https://cdn.example/audio/a-1.webm?Policy=p",
				);
			});
		});

		test("are not inferred when the video uses an unsupported segment layout", async () => {
			const unsupportedVideo = audioOnly.replace(
				"</Period>",
				'<AdaptationSet id="1" contentType="video"><Representation id="1" bandwidth="1500000" codecs="vp9" mimeType="video/webm" width="1280" height="720"><SegmentList><Initialization sourceURL="v-init.webm"/><SegmentURL media="v-0.webm"/></SegmentList></Representation></AdaptationSet></Period>',
			);
			await withManifest(unsupportedVideo, async (dir) => {
				await expect(
					materializeMpdAsHlsPlaylist(url, dir, undefined, {
						allowAudioOnly: true,
					}),
				).rejects.toThrow(
					"DASH manifest did not contain a supported video track",
				);
			});
		});
	});

	test.each([
		["a repeat count", "PT1S", '<S t="0" d="1" r="1000000000"/>'],
		[
			"an open-ended repeat up to the next entry",
			"PT1S",
			'<S t="0" d="1" r="-1"/><S t="86400000" d="1000"/>',
		],
		[
			"an open-ended repeat up to the duration",
			"PT24H",
			'<S t="0" d="1" r="-1"/>',
		],
	])(
		"stops a SegmentTimeline with %s before expanding it",
		async (_, duration, timeline) => {
			const startedAt = performance.now();
			await withManifest(
				`<MPD mediaPresentationDuration="${duration}"><Period><AdaptationSet mimeType="video/mp4"><Representation id="v" bandwidth="1000000"><SegmentTemplate media="seg-$Time$.m4s" initialization="init.mp4" timescale="1000"><SegmentTimeline>${timeline}</SegmentTimeline></SegmentTemplate></Representation></AdaptationSet></Period></MPD>`,
				async (dir) => {
					await expect(
						materializeMpdAsHlsPlaylist(
							"https://cdn.example/r/manifest.mpd",
							dir,
						),
					).rejects.toThrow(/^DASH /);
					const path = await materializeStreamingInput(
						"https://cdn.example/r/manifest.mpd",
						dir,
					);
					expect(path.endsWith(".mpd")).toBe(true);
				},
			);
			expect(performance.now() - startedAt).toBeLessThan(5_000);
		},
	);
});

describe("browser H.264 captures", () => {
	const sections = ["320x240", "240x180", "320x240"];
	let workDir: string;
	let constantSize: string;
	let changingSize: string;

	function readFrameSizes(filePath: string): string[] {
		return execFileSync("ffprobe", [
			"-v",
			"error",
			"-select_streams",
			"v:0",
			"-show_entries",
			"frame=width,height",
			"-of",
			"csv=p=0",
			filePath,
		])
			.toString()
			.split("\n")
			.flatMap((line) => /^\d+,\d+/.exec(line) ?? [])
			.map((size) => size.replace(",", "x"));
	}

	function readVideoTag(filePath: string): string {
		return execFileSync("ffprobe", [
			"-v",
			"error",
			"-select_streams",
			"v:0",
			"-show_entries",
			"stream=codec_tag_string",
			"-of",
			"default=noprint_wrappers=1:nokey=1",
			filePath,
		])
			.toString()
			.trim();
	}

	function fragmentedAvc3(
		name: string,
		sizes: string[],
		spsIds: number[] = sizes.map(() => 0),
	): string {
		const annexB = join(workDir, `${name}.h264`);
		writeFileSync(
			annexB,
			Buffer.concat(
				sizes.map((size, index) => {
					const part = join(workDir, `${name}-${index}.h264`);
					execFileSync("ffmpeg", [
						"-v",
						"error",
						"-f",
						"lavfi",
						"-i",
						`testsrc2=s=${size}:r=30:d=1`,
						"-c:v",
						"libx264",
						"-preset",
						"ultrafast",
						"-g",
						"30",
						"-x264-params",
						`sps-id=${spsIds[index]}`,
						"-pix_fmt",
						"yuv420p",
						"-f",
						"h264",
						"-y",
						part,
					]);
					return readFileSync(part);
				}),
			),
		);
		const output = join(workDir, `${name}.mp4`);
		execFileSync("ffmpeg", [
			"-v",
			"error",
			"-f",
			"h264",
			"-r",
			"30",
			"-i",
			annexB,
			"-f",
			"lavfi",
			"-i",
			`sine=d=${sizes.length}`,
			"-c:v",
			"copy",
			"-tag:v",
			"avc3",
			"-c:a",
			"aac",
			"-shortest",
			"-movflags",
			"frag_keyframe+empty_moov+default_base_moof",
			"-y",
			output,
		]);
		return output;
	}

	function readAvcConfig(filePath: string): Uint8Array {
		const bytes = readFileSync(filePath);
		const type = bytes.indexOf("avcC");
		return bytes.subarray(type + 4, type - 4 + bytes.readUInt32BE(type - 4));
	}

	function withSecondHeaderSize(): string {
		const source = fragmentedAvc3("two-sizes", ["320x240", "240x180"], [0, 1]);
		const second = fragmentedAvc3("second-size", ["240x180"], [1]);
		const extra = readAvcParameterSets(readAvcConfig(second));
		if (!extra) throw new Error("Missing SPS or PPS");
		const bytes = readFileSync(source);
		const start = bytes.indexOf("avcC") + 4;
		const pps = start + 8 + bytes.readUInt16BE(start + 6);
		const end = pps + 3 + bytes.readUInt16BE(pps + 1);
		const entry = (set: Buffer) =>
			Buffer.concat([Buffer.from([set.length >> 8, set.length & 255]), set]);
		const [sps2, pps2] = extra.sets.map(entry);
		if (!sps2 || !pps2) throw new Error("Missing second size");
		const grown = Buffer.concat([
			bytes.subarray(0, pps),
			sps2,
			Buffer.from([2]),
			bytes.subarray(pps + 1, end),
			pps2,
			bytes.subarray(end),
		]);
		grown[start + 5] = 0xe2;
		for (const box of [
			"moov",
			"trak",
			"mdia",
			"minf",
			"stbl",
			"stsd",
			"avc3",
			"avcC",
		]) {
			const at = grown.indexOf(box) - 4;
			grown.writeUInt32BE(
				grown.readUInt32BE(at) + grown.length - bytes.length,
				at,
			);
		}
		const output = join(workDir, "both-sizes-in-header.mp4");
		writeFileSync(output, grown);
		return output;
	}

	function withoutHeaderParameterSets(source: string, name: string): string {
		const bytes = Buffer.from(readFileSync(source));
		bytes[bytes.indexOf("avcC") + 4 + 5] = 0xe0;
		const output = join(workDir, `${name}.mp4`);
		writeFileSync(output, bytes);
		return output;
	}

	function withSecondVideoTrack(source: string, name: string): string {
		const output = join(workDir, `${name}.mp4`);
		execFileSync("ffmpeg", [
			"-v",
			"error",
			"-i",
			source,
			"-f",
			"lavfi",
			"-i",
			"testsrc2=s=160x120:r=30:d=2",
			"-map",
			"0",
			"-map",
			"1:v",
			"-c",
			"copy",
			"-c:v:1",
			"libx264",
			"-preset",
			"ultrafast",
			"-tag:v",
			"avc3",
			"-movflags",
			"frag_keyframe+empty_moov+default_base_moof",
			"-y",
			output,
		]);
		return output;
	}

	function withEmptyFirstSampleDescription(
		source: string,
		name: string,
	): string {
		const bytes = readFileSync(source);
		const stsd = bytes.indexOf("stsd") - 4;
		const stsdEnd = stsd + bytes.readUInt32BE(stsd);
		const entry = bytes.subarray(stsd + 16, stsdEnd);
		const emptied = Buffer.from(entry);
		emptied[emptied.indexOf("avcC") + 4 + 5] = 0xe0;
		const grown = Buffer.concat([
			bytes.subarray(0, stsd + 16),
			emptied,
			entry,
			bytes.subarray(stsdEnd),
		]);
		grown.writeUInt32BE(2, stsd + 12);
		for (const box of ["moov", "trak", "mdia", "minf", "stbl", "stsd"]) {
			const at = grown.indexOf(box) - 4;
			grown.writeUInt32BE(grown.readUInt32BE(at) + entry.length, at);
		}
		const output = join(workDir, `${name}.mp4`);
		writeFileSync(output, grown);
		return output;
	}

	const hasUsableHeader = (filePath: string) =>
		readAvcParameterSets(readAvcConfig(filePath)) !== null;

	let headerWithoutParameterSets: string;
	let newParameterSetsAtSameSize: string;
	let twoVideoTracks: string;
	let twoSampleDescriptions: string;

	beforeAll(() => {
		workDir = mkdtempSync(join(tmpdir(), "cap-browser-h264-"));
		constantSize = fragmentedAvc3("constant", ["320x240", "320x240"]);
		changingSize = fragmentedAvc3("changing", sections);
		headerWithoutParameterSets = withoutHeaderParameterSets(
			constantSize,
			"no-header-parameter-sets",
		);
		newParameterSetsAtSameSize = fragmentedAvc3(
			"new-parameter-sets",
			["320x240", "320x240"],
			[0, 1],
		);
		twoVideoTracks = withSecondVideoTrack(constantSize, "two-video-tracks");
		twoSampleDescriptions = withEmptyFirstSampleDescription(
			constantSize,
			"two-sample-descriptions",
		);
	});

	afterAll(() => {
		rmSync(workDir, { recursive: true, force: true });
	});

	async function processed(source: string) {
		const output = await processVideo(
			source,
			await probeVideo(`file://${source}`),
		);
		tempFiles.push(output.path);
		const result = {
			tag: readVideoTag(output.path),
			usableHeader: hasUsableHeader(output.path),
			sizes: readFrameSizes(output.path),
			hash: readDecodedStreamHash(output.path, "v"),
		};
		await output.cleanup();
		return result;
	}

	async function remuxed(source: string) {
		const output = await copyFileToMp4(source);
		tempFiles.push(output.path);
		const result = {
			tag: readVideoTag(output.path),
			hash: readDecodedStreamHash(output.path, "v"),
		};
		await output.cleanup();
		return result;
	}

	test("the fixtures carry what each case needs", () => {
		expect(new Set(readFrameSizes(changingSize))).toEqual(new Set(sections));
		expect(readFrameSizes(newParameterSetsAtSameSize)).toHaveLength(60);
		expect(new Set(readFrameSizes(newParameterSetsAtSameSize))).toEqual(
			new Set(["320x240"]),
		);
		for (const source of [
			constantSize,
			changingSize,
			newParameterSetsAtSameSize,
			twoVideoTracks,
		]) {
			expect(readVideoTag(source)).toBe("avc3");
			expect(hasUsableHeader(source)).toBe(true);
		}
		expect(hasUsableHeader(headerWithoutParameterSets)).toBe(false);
		expect(hasUsableHeader(twoSampleDescriptions)).toBe(false);
		expect(readFrameSizes(twoSampleDescriptions)).toHaveLength(60);
	});

	test("requires the whole capture to fit both scan limits before relabelling", async () => {
		const bytes = execFileSync("ffprobe", [
			"-v",
			"error",
			"-select_streams",
			"v:0",
			"-show_entries",
			"packet=size",
			"-of",
			"csv=p=0",
			constantSize,
		])
			.toString()
			.trim()
			.split("\n")
			.reduce((total, size) => total + Number(size), 0);
		expect(
			await avc3HeaderCoveringStream(constantSize, undefined, {
				samples: 60,
				bytes,
			}),
		).not.toBeNull();
		expect(
			await avc3HeaderCoveringStream(constantSize, undefined, {
				samples: 59,
				bytes,
			}),
		).toBeNull();
		expect(
			await avc3HeaderCoveringStream(constantSize, undefined, {
				samples: 60,
				bytes: bytes - 1,
			}),
		).toBeNull();
	});

	test("copies a capture whose header holds every parameter set and labels it avc1", async () => {
		const output = await processed(constantSize);
		expect(output.tag).toBe("avc1");
		expect(output.usableHeader).toBe(true);
		expect(output.hash).toBe(readDecodedStreamHash(constantSize, "v"));
		expect(output.sizes).toHaveLength(60);
	});

	test("re-encodes a capture that changes size to its first size", async () => {
		const output = await processed(changingSize);
		expect(output.tag).toBe("avc1");
		expect(output.usableHeader).toBe(true);
		expect(output.sizes).toHaveLength(90);
		expect(new Set(output.sizes)).toEqual(new Set(["320x240"]));
	});

	test("refuses to relabel a capture switching sizes within one header", async () => {
		const source = withSecondHeaderSize();
		expect((readAvcConfig(source)[5] ?? 0) & 0x1f).toBe(2);
		expect(new Set(readFrameSizes(source))).toEqual(
			new Set(["320x240", "240x180"]),
		);
		const copy = await remuxed(source);
		expect(copy.tag).toBe("avc3");
		expect(copy.hash).toBe(readDecodedStreamHash(source, "v"));
		const output = await processed(source);
		expect(output.tag).toBe("avc1");
		expect(output.sizes).toHaveLength(60);
		expect(new Set(output.sizes)).toEqual(new Set(["320x240"]));
	});

	test("re-encodes a capture that needs parameter sets its header lacks", async () => {
		for (const source of [
			newParameterSetsAtSameSize,
			headerWithoutParameterSets,
			twoVideoTracks,
			twoSampleDescriptions,
		]) {
			const output = await processed(source);
			expect(output.tag).toBe("avc1");
			expect(output.usableHeader).toBe(true);
			expect(output.hash).not.toBe(readDecodedStreamHash(source, "v"));
		}
	});

	test("a remux relabels only a capture whose header holds every parameter set", async () => {
		const tags = [];
		for (const source of [
			constantSize,
			changingSize,
			newParameterSetsAtSameSize,
			headerWithoutParameterSets,
			twoVideoTracks,
			twoSampleDescriptions,
		]) {
			const output = await remuxed(source);
			expect(output.hash).toBe(readDecodedStreamHash(source, "v"));
			tags.push(output.tag);
		}
		expect(tags).toEqual(["avc1", "avc3", "avc3", "avc3", "avc3", "avc3"]);
	});
});
