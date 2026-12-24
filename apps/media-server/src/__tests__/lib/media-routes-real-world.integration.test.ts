import {
	afterAll,
	beforeAll,
	beforeEach,
	describe,
	expect,
	mock,
	spyOn,
	test,
} from "bun:test";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { readFile, writeFile } from "node:fs/promises";
import os, { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { pathToFileURL } from "node:url";
import type appType from "../../app";
import * as audioLevels from "../../lib/audio-levels";
import * as containerCpu from "../../lib/container-cpu";
import * as containerMemory from "../../lib/container-memory";
import type { Job, JobProgress } from "../../lib/job-manager";
import { waitForDrain } from "../../lib/lifecycle";
import { withTimeout } from "../../lib/media-common";
import { probeVideoFile } from "../../lib/media-probe";
import * as mediaVideo from "../../lib/media-video";
import * as recordingVerification from "../../lib/recording-verification";

const FIXTURES_DIR = join(import.meta.dir, "..", "fixtures");
const TEST_VIDEO_WITH_AUDIO = join(FIXTURES_DIR, "test-with-audio.mp4");
const TEST_VIDEO_NO_AUDIO = join(FIXTURES_DIR, "test-no-audio.mp4");
const MEDIA_SERVER_SECRET = "test-secret";
const AUTH_HEADERS = {
	"Content-Type": "application/json",
	"x-media-server-secret": MEDIA_SERVER_SECRET,
};

let app: typeof appType;
let getJob: typeof import("../../lib/job-manager").getJob;
let deleteJob: typeof import("../../lib/job-manager").deleteJob;
let cleanupExpiredJobs: typeof import("../../lib/job-manager").cleanupExpiredJobs;
let server: ReturnType<typeof Bun.serve>;
let baseUrl = "";
let tempDir = "";

const uploadedArtifacts = new Map<string, Uint8Array>();
const uploadFailures = new Map<string, number>();
const uploadGates = new Map<string, () => Promise<void> | void>();
const uploadRequests: string[] = [];
const fixtureReads: string[] = [];
const webhookPhases: JobProgress["phase"][] = [];
const recordingSources = new Map<string, Uint8Array>();
const sourceReads: {
	path: string;
	ifMatch: string | null;
	verification: string | null;
}[] = [];
const uploadConditions: (string | null)[] = [];
const multipartCallbacks: { action: string; payload: unknown }[] = [];
let rejectMultipartSigning = false;
let sourceFault:
	| "changed"
	| "missing"
	| "corrupt"
	| "corrupt-audio"
	| undefined;
let corruptRecordingReadback = false;
let transientFixtureFailures = 0;
let permanentFixtureFailures = 0;
let slowFixtureCancellations = 0;

function fileUrl(path: string) {
	return pathToFileURL(path).toString();
}

function fixtureUrl(name = "test-with-audio.mp4") {
	return `${baseUrl}/fixtures/${name}`;
}

function encodeAtLevel52(videoFilter: string) {
	return [
		"-vf",
		videoFilter,
		"-c:v",
		"libx264",
		"-preset",
		"ultrafast",
		"-pix_fmt",
		"yuv420p",
		"-level",
		"5.2",
		"-c:a",
		"copy",
	];
}

function restoreSourcePath(name: string) {
	return join(name.startsWith("test-") ? FIXTURES_DIR : tempDir, name);
}

function uploadUrl(name: string) {
	return `${baseUrl}/uploads/${name}`;
}

function objectIdentity(bytes: Uint8Array): string {
	return `"${createHash("sha256").update(bytes).digest("hex")}"`;
}

function fencedMuxRequest(name: string) {
	return {
		videoId: name,
		userId: "fenced-user",
		generation: "fenced-generation",
		attemptId: `attempt-${name}`,
		manifestSha256: "a".repeat(64),
		inventorySha256: "b".repeat(64),
		webhookUrl: `${baseUrl}/ignored-webhook`,
		webhookSecret: MEDIA_SERVER_SECRET,
		outputKey: `recording-generations/${name}/result.mp4`,
		outputUpload: {
			type: "put",
			url: uploadUrl(`${name}.mp4`),
			ifNoneMatch: "*",
		},
		outputVerificationUrl: uploadUrl(`${name}.mp4`),
		videoInitUrl: `${baseUrl}/recording-sources/video-init.mp4`,
		videoSegmentUrls: [`${baseUrl}/recording-sources/video-segment.m4s`],
		audioInitUrl: `${baseUrl}/recording-sources/audio-init.mp4`,
		audioSegmentUrls: [`${baseUrl}/recording-sources/audio-segment.m4s`],
		requiredAudio: true,
		expectedDuration: 0.1,
		sourceObjects: [...recordingSources].map(([path, bytes]) => ({
			url: `${baseUrl}${path}`,
			objectIdentity: objectIdentity(bytes),
			size: bytes.byteLength,
		})),
	};
}

function mediaPostRequest(path: string, body: unknown): Request {
	return new Request(`http://localhost${path}`, {
		method: "POST",
		headers: AUTH_HEADERS,
		body: JSON.stringify(body),
	});
}

function multipartMuxRequest(name: string) {
	const body = fencedMuxRequest(name);
	return {
		...body,
		outputUpload: {
			type: "multipart",
			videoId: body.videoId,
			generation: body.generation,
			attemptId: body.attemptId,
			key: body.outputKey,
			uploadId: `upload-${name}`,
			partSize: 5 * 1024 * 1024,
			signPartUrl: `${baseUrl}/multipart/${name}/sign-part`,
			completeUrl: `${baseUrl}/multipart/${name}/complete`,
			abortUrl: `${baseUrl}/multipart/${name}/abort`,
			webhookSecret: MEDIA_SERVER_SECRET,
		},
	};
}

async function responseBytes(response: Response) {
	return new Uint8Array(await response.arrayBuffer());
}

function expectJpeg(data: Uint8Array) {
	expect(data.length).toBeGreaterThan(0);
	expect(data[0]).toBe(0xff);
	expect(data[1]).toBe(0xd8);
}

function expectMp3(data: Uint8Array) {
	expect(data.length).toBeGreaterThan(0);
	const hasId3Tag = data[0] === 0x49 && data[1] === 0x44 && data[2] === 0x33;
	const hasMpegSync = data[0] === 0xff && (data[1] & 0xe0) === 0xe0;
	expect(hasId3Tag || hasMpegSync).toBe(true);
}

function expectMp4(data: Uint8Array) {
	expect(data.length).toBeGreaterThan(0);
	expect(new TextDecoder().decode(data.slice(4, 8))).toBe("ftyp");
}

async function probeBytesAsMp4(data: Uint8Array, name: string) {
	const path = join(tempDir, `${Date.now()}-${name}`);
	await writeFile(path, data);
	return await probeVideoFile(path);
}

async function waitForTerminalJob(jobId: string): Promise<Job> {
	const startedAt = Date.now();
	while (Date.now() - startedAt < 90000) {
		const job = getJob(jobId);
		if (!job) {
			throw new Error(`Job ${jobId} disappeared`);
		}
		if (
			job.phase === "complete" ||
			job.phase === "error" ||
			job.phase === "cancelled"
		) {
			return job;
		}
		await Bun.sleep(100);
	}

	const job = getJob(jobId);
	throw new Error(
		`Timed out waiting for job ${jobId}; phase=${job?.phase ?? "missing"}`,
	);
}

function uploadedBytes(pathname: string) {
	const bytes = uploadedArtifacts.get(pathname);
	if (!bytes) {
		throw new Error(`Expected upload at ${pathname}`);
	}
	return bytes;
}

async function uploadResponseBytes(pathname: string) {
	const bytes = uploadedArtifacts.get(pathname);
	if (!bytes) return null;
	return bytes;
}

beforeAll(async () => {
	mock.restore();
	process.env.MEDIA_SERVER_WEBHOOK_SECRET = MEDIA_SERVER_SECRET;
	process.env.MEDIA_SERVER_MAX_CONCURRENT_VIDEO_PROCESSES = "4";

	const appModule = await import("../../app");
	const jobManager = await import("../../lib/job-manager");
	app = appModule.default;
	getJob = jobManager.getJob;
	deleteJob = jobManager.deleteJob;
	cleanupExpiredJobs = jobManager.cleanupExpiredJobs;
	tempDir = mkdtempSync(join(tmpdir(), "cap-real-world-routes-"));
	execFileSync("ffmpeg", [
		"-v",
		"error",
		"-i",
		TEST_VIDEO_WITH_AUDIO,
		"-c:v",
		"libvpx-vp9",
		"-deadline",
		"realtime",
		"-cpu-used",
		"8",
		"-c:a",
		"libopus",
		"-threads",
		"1",
		join(tempDir, "chrome.webm"),
	]);
	for (const [name, source, codecs] of [
		["restore-quicktime.mov", TEST_VIDEO_NO_AUDIO, ["-c", "copy"]],
		["restore-vp9.mp4", TEST_VIDEO_NO_AUDIO, ["-c:v", "libvpx-vp9"]],
		[
			"restore-opus.mp4",
			TEST_VIDEO_WITH_AUDIO,
			["-c:v", "copy", "-c:a", "libopus"],
		],
		[
			"restore-10-bit.mp4",
			TEST_VIDEO_WITH_AUDIO,
			["-c:v", "libx264", "-pix_fmt", "yuv420p10le", "-c:a", "copy"],
		],
		[
			"restore-422.mp4",
			TEST_VIDEO_WITH_AUDIO,
			["-c:v", "libx264", "-pix_fmt", "yuv422p", "-c:a", "copy"],
		],
		[
			"restore-level-5.2.mp4",
			TEST_VIDEO_WITH_AUDIO,
			["-c", "copy", "-bsf:v", "h264_metadata=level=5.2"],
		],
		[
			"restore-portrait-level-5.2.mp4",
			TEST_VIDEO_WITH_AUDIO,
			encodeAtLevel52("scale=1080:1920,setsar=1"),
		],
		[
			"restore-720p-120fps-level-5.2.mp4",
			TEST_VIDEO_WITH_AUDIO,
			encodeAtLevel52("scale=1280:720,setsar=1,fps=120"),
		],
		[
			"restore-1080p-120fps-level-5.2.mp4",
			TEST_VIDEO_WITH_AUDIO,
			encodeAtLevel52("scale=1920:1080,setsar=1,fps=120"),
		],
		[
			"restore-1080p-240fps-level-5.2.mp4",
			TEST_VIDEO_WITH_AUDIO,
			encodeAtLevel52("scale=1920:1080,setsar=1,fps=240"),
		],
		[
			"restore-1440p-level-5.2.mp4",
			TEST_VIDEO_WITH_AUDIO,
			encodeAtLevel52("scale=2560:1440"),
		],
	] as const) {
		execFileSync("ffmpeg", [
			"-v",
			"error",
			"-i",
			source,
			...codecs,
			join(tempDir, name),
		]);
	}
	for (const kind of ["video", "audio"] as const) {
		const path = join(tempDir, `${kind}-fragmented.mp4`);
		execFileSync(
			"ffmpeg",
			[
				"-v",
				"error",
				"-i",
				TEST_VIDEO_WITH_AUDIO,
				"-map",
				kind === "video" ? "0:v:0" : "0:a:0",
				"-c",
				"copy",
				"-movflags",
				"+empty_moov+frag_keyframe+default_base_moof",
				path,
			],
			{ stdio: "inherit" },
		);
		const bytes = new Uint8Array(await Bun.file(path).arrayBuffer());
		const view = new DataView(bytes.buffer);
		let split = 0;
		while (
			split + 8 <= bytes.byteLength &&
			new TextDecoder().decode(bytes.subarray(split + 4, split + 8)) !== "moof"
		) {
			const size = view.getUint32(split);
			if (size < 8) throw new Error("Invalid fragmented test fixture");
			split += size;
		}
		if (split + 8 > bytes.byteLength)
			throw new Error("Missing fragmented test fixture media");
		recordingSources.set(
			`/recording-sources/${kind}-init.mp4`,
			bytes.slice(0, split),
		);
		recordingSources.set(
			`/recording-sources/${kind}-segment.m4s`,
			bytes.slice(split),
		);
	}

	server = Bun.serve({
		hostname: "127.0.0.1",
		port: 0,
		async fetch(request) {
			const url = new URL(request.url);
			if (request.method === "POST" && url.pathname === "/ignored-webhook") {
				const payload = (await request.json()) as JobProgress;
				webhookPhases.push(payload.phase);
				if (!payload.recordingWorker)
					return new Response(null, { status: 200 });
				if (
					request.headers.get("x-media-server-secret") !== MEDIA_SERVER_SECRET
				)
					return new Response(null, { status: 401 });
				return Response.json({
					recordingWorker: {
						version: 1,
						status: "accepted",
						generation: payload.generation,
						attemptId: payload.attemptId,
						jobId: payload.jobId,
						sequence: payload.recordingWorker.sequence,
						leaseDurationMs: 300_000,
					},
				});
			}
			if (request.method === "POST" && url.pathname.startsWith("/multipart/")) {
				const [, , name, action] = url.pathname.split("/");
				const payload: unknown = await request.json();
				multipartCallbacks.push({ action, payload });
				if (
					request.headers.get("x-media-server-secret") !== MEDIA_SERVER_SECRET
				)
					return new Response(null, { status: 401 });
				if (action === "sign-part")
					return rejectMultipartSigning
						? new Response(null, { status: 403 })
						: Response.json({ url: uploadUrl(`${name}.part`) });
				if (action === "complete") {
					const bytes = uploadedBytes(`/uploads/${name}.part`);
					uploadedArtifacts.set(`/uploads/${name}.mp4`, bytes);
					return Response.json({ objectIdentity: objectIdentity(bytes) });
				}
				if (action === "abort") return Response.json({ success: true });
			}
			const source = recordingSources.get(url.pathname);
			if (source && request.method === "GET") {
				sourceReads.push({
					path: url.pathname,
					ifMatch: request.headers.get("if-match"),
					verification: request.headers.get("x-cap-recording-verification"),
				});
				const affected = url.pathname.endsWith(
					sourceFault === "corrupt-audio"
						? "audio-segment.m4s"
						: "video-segment.m4s",
				);
				if (affected && sourceFault === "missing")
					return new Response(null, { status: 404 });
				if (
					request.headers.get("if-match") !== objectIdentity(source) ||
					request.headers.get("x-cap-recording-verification") !== "1" ||
					(affected && sourceFault === "changed")
				)
					return new Response(null, { status: 412 });
				return new Response(
					Uint8Array.from(
						affected &&
							(sourceFault === "corrupt" || sourceFault === "corrupt-audio")
							? new Uint8Array(source.byteLength)
							: source,
					).buffer,
					{
						headers: {
							ETag: objectIdentity(source),
							"Content-Length": String(source.byteLength),
						},
					},
				);
			}

			if (request.method === "GET" || request.method === "HEAD") {
				if (url.pathname === "/fixtures/permanent-unavailable.m4s") {
					permanentFixtureFailures++;
					return new Response("Unavailable", { status: 503 });
				}
				if (url.pathname === "/fixtures/slow-segment.m4s") {
					return new Response(
						new ReadableStream({
							start(controller) {
								controller.enqueue(new Uint8Array(1024));
							},
							cancel() {
								slowFixtureCancellations++;
							},
						}),
					);
				}
				if (
					request.method === "GET" &&
					url.pathname === "/fixtures/transient-no-audio.mp4" &&
					transientFixtureFailures < 2
				) {
					transientFixtureFailures++;
					return new Response("Unavailable", { status: 503 });
				}
				const fixturePath =
					url.pathname === "/fixtures/test-no-audio.mp4"
						? TEST_VIDEO_NO_AUDIO
						: url.pathname === "/fixtures/transient-no-audio.mp4"
							? TEST_VIDEO_NO_AUDIO
							: url.pathname === "/fixtures/test-with-audio.mp4"
								? TEST_VIDEO_WITH_AUDIO
								: url.pathname === "/fixtures/chrome.webm" ||
										url.pathname.startsWith("/fixtures/restore-")
									? join(tempDir, basename(url.pathname))
									: null;

				if (fixturePath) {
					if (request.method === "GET") fixtureReads.push(url.pathname);
					const fixture = Bun.file(fixturePath);
					const headers = {
						"Content-Type": fixturePath.endsWith(".webm")
							? "video/webm"
							: "video/mp4",
						"Content-Length": String(await fixture.size),
					};
					return request.method === "HEAD"
						? new Response(null, { headers })
						: new Response(fixture, { headers });
				}
			}

			if (
				(request.method === "GET" || request.method === "HEAD") &&
				url.pathname.startsWith("/uploads/")
			) {
				const bytes = await uploadResponseBytes(url.pathname);
				if (!bytes) return new Response("Not found", { status: 404 });
				const headers = {
					"Content-Type": "video/mp4",
					"Content-Length": bytes.byteLength.toString(),
					ETag: objectIdentity(bytes),
				};
				if (
					request.headers.has("if-match") &&
					request.headers.get("if-match") !== headers.ETag
				)
					return new Response(null, { status: 412 });
				if (request.headers.get("range") === "bytes=0-0")
					return new Response(Uint8Array.from(bytes.subarray(0, 1)).buffer, {
						status: 206,
						headers: {
							...headers,
							"Content-Length": "1",
							"Content-Range": `bytes 0-0/${bytes.byteLength}`,
						},
					});
				if (corruptRecordingReadback)
					return new Response(new Uint8Array(bytes.byteLength), { headers });
				return request.method === "HEAD"
					? new Response(null, { headers })
					: new Response(Uint8Array.from(bytes).buffer, { headers });
			}

			if (request.method === "PUT" && url.pathname.startsWith("/uploads/")) {
				uploadRequests.push(url.pathname);
				await uploadGates.get(url.pathname)?.();
				const failureStatus = uploadFailures.get(url.pathname);
				if (failureStatus) {
					return new Response("Storage unavailable", { status: failureStatus });
				}
				uploadConditions.push(request.headers.get("if-none-match"));
				if (
					url.pathname.endsWith("/attempt-b2-mux.mp4") &&
					request.headers.get("if-none-match") === "*"
				) {
					return new Response(
						"<Error><Code>NotImplemented</Code><Header>If-None-Match</Header></Error>",
						{ status: 501, headers: { "Content-Type": "application/xml" } },
					);
				}
				if (
					request.headers.get("if-none-match") === "*" &&
					uploadedArtifacts.has(url.pathname)
				)
					return new Response(null, { status: 412 });
				if (url.pathname === "/uploads/stale-edit-output.mp4") {
					uploadedArtifacts.set(
						url.pathname,
						new Uint8Array(await Bun.file(TEST_VIDEO_WITH_AUDIO).arrayBuffer()),
					);
				} else {
					uploadedArtifacts.set(
						url.pathname,
						new Uint8Array(await request.arrayBuffer()),
					);
				}
				return new Response(null, {
					status: 200,
					statusText: "OK",
					headers: { ETag: objectIdentity(uploadedBytes(url.pathname)) },
				});
			}

			return new Response("Not found", { status: 404 });
		},
	});
	baseUrl = `http://127.0.0.1:${server.port}`;
});

beforeEach(() => {
	mock.restore();
	spyOn(os, "loadavg").mockReturnValue([0, 0, 0]);
	spyOn(containerCpu, "getContainerCpuLimit").mockReturnValue(4);
	spyOn(containerCpu, "getContainerCpuUsageMicros").mockReturnValue(0);
	spyOn(containerMemory, "getContainerMemoryMetrics").mockReturnValue({
		usageMB: 256,
		workingSetMB: 256,
		reclaimableCacheMB: 0,
		limitMB: 4096,
		pressure: 0.0625,
	});
	uploadedArtifacts.clear();
	uploadFailures.clear();
	uploadGates.clear();
	uploadRequests.length = 0;
	fixtureReads.length = 0;
	webhookPhases.length = 0;
	transientFixtureFailures = 0;
	permanentFixtureFailures = 0;
	slowFixtureCancellations = 0;
	sourceReads.length = 0;
	uploadConditions.length = 0;
	multipartCallbacks.length = 0;
	rejectMultipartSigning = false;
	sourceFault = undefined;
	corruptRecordingReadback = false;
});

afterAll(() => {
	mock.restore();
	server?.stop(true);
	if (tempDir) {
		rmSync(tempDir, { recursive: true, force: true });
	}
});

describe("media routes real-world integration tests", () => {
	test("reports a failed output write without classifying pinned source media as invalid", async () => {
		const mux = spyOn(mediaVideo, "muxMediaTracksToMp4").mockRejectedValue(
			new Error("Could not write output header"),
		);
		let jobId: string | undefined;
		try {
			const response = await app.fetch(
				mediaPostRequest(
					"/video/mux-segments",
					fencedMuxRequest("failed-output-write"),
				),
			);
			expect(response.status).toBe(200);
			jobId = ((await response.json()) as { jobId: string }).jobId;
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("error");
			expect(job.errorCode).toBe("output-invalid");
			expect(job.recordingVerification).toBeUndefined();
			expect(uploadConditions).toHaveLength(0);
		} finally {
			mux.mockRestore();
			if (jobId) deleteJob(jobId);
		}
	});
	test("cancels segmented work at its total deadline without waiting for job cleanup", async () => {
		const originalSetTimeout = globalThis.setTimeout;
		const shortenedDeadline = new Proxy(originalSetTimeout, {
			apply(target, receiver: unknown, parameters: unknown[]) {
				const adjusted = [...parameters];
				if (adjusted[1] === 170 * 60 * 1000) adjusted[1] = 1;
				return Reflect.apply(target, receiver, adjusted);
			},
		});
		const timer = spyOn(globalThis, "setTimeout").mockImplementation(
			shortenedDeadline,
		);
		let jobId: string | undefined;
		try {
			const response = await app.fetch(
				mediaPostRequest("/video/mux-segments", fencedMuxRequest("deadline")),
			);
			expect(response.status).toBe(200);
			jobId = ((await response.json()) as { jobId: string }).jobId;
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("cancelled");
			expect(job.errorCode).toBe("processing-unavailable");
			expect(job.abortController?.signal.aborted).toBe(true);
			expect(job.recordingVerification).toBeUndefined();
			expect(uploadConditions).toHaveLength(0);
		} finally {
			timer.mockRestore();
			if (jobId) deleteJob(jobId);
		}
	});

	test("verifies a fenced legacy MP4 snapshot without trusting an invented duration", async () => {
		const decode = spyOn(recordingVerification, "verifyRemoteRecording");
		const bytesOnly = spyOn(
			recordingVerification,
			"verifyRemoteRecordingBytes",
		);
		const bytes = new Uint8Array(
			await Bun.file(TEST_VIDEO_WITH_AUDIO).arrayBuffer(),
		);
		uploadedArtifacts.set("/uploads/mp4-snapshot.mp4", bytes);
		const response = await app.fetch(
			mediaPostRequest("/video/verify-recording", {
				videoId: "legacy-mp4-snapshot",
				userId: "legacy-user",
				generation: "mp4-generation",
				inventorySha256: "c".repeat(64),
				attemptId: "mp4-attempt",
				videoUrl: uploadUrl("mp4-snapshot.mp4"),
				fileSize: bytes.byteLength,
				requiredAudio: true,
				objectIdentity: '"original-source"',
				originalObjectIdentity: '"original-source"',
				sourceObjectIdentity: objectIdentity(bytes),
				outputKey: "recording-generations/mp4-generation/source.mp4",
				webhookUrl: `${baseUrl}/ignored-webhook`,
				webhookSecret: MEDIA_SERVER_SECRET,
			}),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("complete");
			expect(job.recordingVerification).toMatchObject({
				request: {
					artifact: {
						kind: "mp4",
						duration: 1,
						objectIdentity: '"original-source"',
					},
				},
				objectIdentity: objectIdentity(bytes),
				outputSha256: createHash("sha256").update(bytes).digest("hex"),
			});
			expect(uploadConditions).toHaveLength(0);
			expect(decode).toHaveBeenCalledTimes(1);
			expect(bytesOnly).not.toHaveBeenCalled();
		} finally {
			decode.mockRestore();
			bytesOnly.mockRestore();
			deleteJob(jobId);
		}
	}, 30_000);

	test("verifies pinned fragmented sources through immutable upload and exact remote proof", async () => {
		const sourceDecode = spyOn(
			recordingVerification,
			"inspectRecordingSources",
		);
		const localDecode = spyOn(recordingVerification, "verifyRemuxedRecording");
		const remoteDecode = spyOn(recordingVerification, "verifyRemoteRecording");
		const bytesOnly = spyOn(
			recordingVerification,
			"verifyRemoteRecordingBytes",
		);
		const body = fencedMuxRequest("fenced-mux");
		const response = await app.fetch(
			mediaPostRequest("/video/mux-segments", body),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		const replay = await app.fetch(
			mediaPostRequest("/video/mux-segments", body),
		);
		expect(((await replay.json()) as { jobId: string }).jobId).toBe(jobId);
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("complete");
			expect(job.error).toBeUndefined();
			expect(job.generation).toBe(body.generation);
			expect(job.attemptId).toBe(body.attemptId);
			expect(job.inventorySha256).toBe(body.inventorySha256);
			expect(job.metadata?.duration).toBeCloseTo(1, 3);
			expect(sourceDecode.mock.calls.length).toBeLessThanOrEqual(1);
			expect(localDecode).toHaveBeenCalledTimes(1);
			expect(remoteDecode).not.toHaveBeenCalled();
			expect(bytesOnly).toHaveBeenCalledTimes(1);
			expect(uploadConditions).toEqual(["*"]);
			expect(sourceReads).toHaveLength(body.sourceObjects.length);
			for (const read of sourceReads) {
				expect(read.ifMatch).toBe(
					objectIdentity(recordingSources.get(read.path) ?? new Uint8Array()),
				);
				expect(read.verification).toBe("1");
			}
			const bytes = uploadedBytes("/uploads/fenced-mux.mp4");
			expect(job.recordingVerification).toMatchObject({
				fullDecode: true,
				objectIdentity: objectIdentity(bytes),
				outputKey: body.outputKey,
				outputSha256: createHash("sha256").update(bytes).digest("hex"),
				sourceProof: {
					version: 1,
					manifestSha256: body.manifestSha256,
					inventorySha256: body.inventorySha256,
					sourcePreserved: true,
					hasAudio: true,
					audioVerified: true,
				},
			});
		} finally {
			sourceDecode.mockRestore();
			localDecode.mockRestore();
			remoteDecode.mockRestore();
			bytesOnly.mockRestore();
			deleteJob(jobId);
		}
	}, 30_000);

	test("uploads mux previews only after the recording output is verified", async () => {
		const body = {
			...fencedMuxRequest("mux-previews"),
			thumbnailPresignedUrl: uploadUrl("mux-previews.jpg"),
			previewGifPresignedUrl: uploadUrl("mux-previews.gif"),
		};
		const response = await app.fetch(
			mediaPostRequest("/video/mux-segments", body),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("complete");
			expect(uploadRequests[0]).toBe("/uploads/mux-previews.mp4");
			expect([...uploadRequests].sort()).toEqual([
				"/uploads/mux-previews.gif",
				"/uploads/mux-previews.jpg",
				"/uploads/mux-previews.mp4",
			]);
			expect(
				uploadedBytes("/uploads/mux-previews.jpg").byteLength,
			).toBeGreaterThan(0);
			expect(
				uploadedBytes("/uploads/mux-previews.gif").byteLength,
			).toBeGreaterThan(0);
		} finally {
			deleteJob(jobId);
		}
	}, 30_000);

	test("uploads the thumbnail and preview GIF together and keeps one when the other fails", async () => {
		let gifStarted: () => void = () => {};
		const gifRequested = new Promise<void>((resolve) => {
			gifStarted = resolve;
		});
		uploadGates.set("/uploads/mux-previews-together.jpg", () =>
			Promise.race([
				gifRequested,
				new Promise<void>((resolve) => setTimeout(resolve, 5_000)),
			]),
		);
		uploadGates.set("/uploads/mux-previews-together.gif", () => gifStarted());
		uploadFailures.set("/uploads/mux-previews-together.jpg", 403);
		const body = {
			...fencedMuxRequest("mux-previews-together"),
			thumbnailPresignedUrl: uploadUrl("mux-previews-together.jpg"),
			previewGifPresignedUrl: uploadUrl("mux-previews-together.gif"),
		};
		const response = await app.fetch(
			mediaPostRequest("/video/mux-segments", body),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		const started = Date.now();
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("complete");
			expect(uploadRequests[0]).toBe("/uploads/mux-previews-together.mp4");
			expect([...uploadRequests].sort()).toEqual([
				"/uploads/mux-previews-together.gif",
				"/uploads/mux-previews-together.jpg",
				"/uploads/mux-previews-together.mp4",
			]);
			// The thumbnail is held until the GIF upload starts, so a sequential upload would wait out the 5 s gate.
			expect(Date.now() - started).toBeLessThan(4_500);
			expect(
				uploadedBytes("/uploads/mux-previews-together.gif").byteLength,
			).toBeGreaterThan(0);
		} finally {
			deleteJob(jobId);
		}
	}, 30_000);

	test("skips mux previews when the recording output upload fails", async () => {
		uploadFailures.set("/uploads/mux-previews-failed.mp4", 403);
		const body = {
			...fencedMuxRequest("mux-previews-failed"),
			thumbnailPresignedUrl: uploadUrl("mux-previews-failed.jpg"),
			previewGifPresignedUrl: uploadUrl("mux-previews-failed.gif"),
		};
		const response = await app.fetch(
			mediaPostRequest("/video/mux-segments", body),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("error");
			expect(uploadRequests).toEqual(["/uploads/mux-previews-failed.mp4"]);
		} finally {
			deleteJob(jobId);
		}
	}, 30_000);

	test("runs optional audio correction on the local verified file after publication and retains success if it fails", async () => {
		let observed: () => void = () => {};
		const observations: Record<string, unknown>[] = [];
		const called = new Promise<void>((resolve) => {
			observed = resolve;
		});
		const audio = spyOn(
			audioLevels,
			"enhanceLocalRecording",
		).mockImplementation(async (input) => {
			try {
				observations.push({
					phase: getJob(input.jobId)?.phase,
					webhookPhase: webhookPhases.at(-1),
					matchesPublishedBytes:
						objectIdentity(await readFile(input.path)) === input.sourceIdentity,
					sourceKey: input.sourceKey,
				});
			} finally {
				observed();
			}
			throw new Error("Optional correction unavailable");
		});
		let jobId: string | undefined;
		try {
			const body = { ...fencedMuxRequest("local-audio"), audioLevels: true };
			const response = await app.fetch(
				mediaPostRequest("/video/mux-segments", body),
			);
			expect(response.status).toBe(200);
			jobId = ((await response.json()) as { jobId: string }).jobId;
			await withTimeout(called, 10_000);
			await new Promise((resolve) => setTimeout(resolve, 25));
			expect(getJob(jobId)?.phase).toBe("complete");
			expect(getJob(jobId)?.error).toBeUndefined();
			expect(audio).toHaveBeenCalledTimes(1);
			expect(observations).toEqual([
				{
					phase: "complete",
					webhookPhase: "complete",
					matchesPublishedBytes: true,
					sourceKey: "recording-generations/local-audio/result.mp4",
				},
			]);
			expect(sourceReads).toHaveLength(body.sourceObjects.length);
		} finally {
			audio.mockRestore();
			if (jobId) deleteJob(jobId);
		}
	}, 30_000);

	test("downloads Chrome input once and corrects the local MP4 only after publishing the original", async () => {
		let observed: () => void = () => {};
		const called = new Promise<void>((resolve) => {
			observed = resolve;
		});
		const observations: Record<string, unknown>[] = [];
		let outputPath: string | undefined;
		const audio = spyOn(
			audioLevels,
			"enhanceLocalRecording",
		).mockImplementation(async (input) => {
			try {
				outputPath = input.path;
				observations.push({
					phase: getJob(input.jobId)?.phase,
					webhookPhase: webhookPhases.at(-1),
					matchesPublishedBytes:
						objectIdentity(await readFile(input.path)) === input.sourceIdentity,
					sourceKey: input.sourceKey,
				});
			} finally {
				observed();
			}
			throw new Error("Optional correction unavailable");
		});
		let jobId: string | undefined;
		try {
			const response = await app.fetch(
				mediaPostRequest("/video/process", {
					videoId: "chrome-audio",
					userId: "owner",
					audioLevels: true,
					videoUrl: fixtureUrl("chrome.webm"),
					inputExtension: ".webm",
					outputPresignedUrl: uploadUrl("chrome-audio.mp4"),
					webhookUrl: `${baseUrl}/ignored-webhook`,
					webhookSecret: MEDIA_SERVER_SECRET,
				}),
			);
			expect(response.status).toBe(200);
			jobId = ((await response.json()) as { jobId: string }).jobId;
			await withTimeout(called, 10_000);
			await withTimeout(
				(async () => {
					while (outputPath && (await Bun.file(outputPath).exists()))
						await Bun.sleep(10);
				})(),
				2_000,
			);
			expect(getJob(jobId)?.phase).toBe("complete");
			expect(getJob(jobId)?.error).toBeUndefined();
			expect(audio).toHaveBeenCalledTimes(1);
			expect(observations).toEqual([
				{
					phase: "complete",
					webhookPhase: "complete",
					matchesPublishedBytes: true,
					sourceKey: "owner/chrome-audio/result.mp4",
				},
			]);
			expect(fixtureReads).toEqual(["/fixtures/chrome.webm"]);
			expect(uploadRequests).toEqual(["/uploads/chrome-audio.mp4"]);
		} finally {
			audio.mockRestore();
			if (jobId) deleteJob(jobId);
		}
	}, 30_000);

	test("stops the output hash before cleanup when the decode check fails first", async () => {
		let hashAborted = false;
		let hashSettled = false;
		const hashing = spyOn(
			recordingVerification,
			"hashRecordingUpload",
		).mockImplementation(
			(_path, _upload, signal) =>
				new Promise<{ sha256: string }>((_resolve, reject) => {
					signal?.addEventListener("abort", () => {
						hashAborted = true;
						setTimeout(() => {
							hashSettled = true;
							reject(new Error("Hash stopped"));
						}, 50);
					});
				}),
		);
		const verifying = spyOn(
			recordingVerification,
			"verifyRemuxedRecording",
		).mockRejectedValue(new Error("Recording decoder failed to start"));
		let jobId: string | undefined;
		try {
			const response = await app.fetch(
				mediaPostRequest(
					"/video/mux-segments",
					fencedMuxRequest("hash-after-failed-decode"),
				),
			);
			jobId = ((await response.json()) as { jobId: string }).jobId;
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("error");
			expect(hashAborted).toBe(true);
			expect(hashSettled).toBe(true);
		} finally {
			hashing.mockRestore();
			verifying.mockRestore();
			if (jobId) deleteJob(jobId);
		}
	}, 30_000);

	// Hashing now overlaps the decode check, so whichever check reads the changed bytes first refuses it.
	test("refuses a local output changed while it is decoded and hashed", async () => {
		const originalHash = recordingVerification.hashRecordingUpload;
		const hashing = spyOn(
			recordingVerification,
			"hashRecordingUpload",
		).mockImplementation(async (path, upload, signal) => {
			const digest = await originalHash(path, upload, signal);
			const bytes = await readFile(path);
			bytes[bytes.length - 1] ^= 1;
			await writeFile(path, bytes);
			return digest;
		});
		let jobId: string | undefined;
		try {
			const response = await app.fetch(
				mediaPostRequest(
					"/video/mux-segments",
					fencedMuxRequest("changed-local-output"),
				),
			);
			expect(response.status).toBe(200);
			jobId = ((await response.json()) as { jobId: string }).jobId;
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("error");
			expect(job.error).toMatch(
				/Local recording changed during verification|does not preserve the source/,
			);
			expect(job.errorCode).toBe("output-invalid");
			expect(job.recordingVerification).toBeUndefined();
			expect(uploadConditions).toHaveLength(0);
		} finally {
			hashing.mockRestore();
			if (jobId) deleteJob(jobId);
		}
	}, 30_000);

	test.each([false, true])(
		"preserves multipart attempt fencing through callbacks with signing failure %s",
		async (rejectSigning) => {
			rejectMultipartSigning = rejectSigning;
			const body = multipartMuxRequest(`fenced-multipart-${rejectSigning}`);
			const response = await app.fetch(
				mediaPostRequest("/video/mux-segments", body),
			);
			expect(response.status).toBe(200);
			const { jobId } = (await response.json()) as { jobId: string };
			try {
				const job = await waitForTerminalJob(jobId);
				expect(job.phase).toBe(rejectSigning ? "error" : "complete");
				expect(multipartCallbacks.map(({ action }) => action)).toEqual(
					rejectSigning ? ["sign-part", "abort"] : ["sign-part", "complete"],
				);
				for (const callback of multipartCallbacks)
					expect(callback.payload).toMatchObject({
						videoId: body.videoId,
						generation: body.generation,
						attemptId: body.attemptId,
						key: body.outputKey,
						uploadId: body.outputUpload.uploadId,
					});
				if (rejectSigning) expect(job.recordingVerification).toBeUndefined();
				else
					expect(job.recordingVerification?.sourceProof?.sourcePreserved).toBe(
						true,
					);
			} finally {
				deleteJob(jobId);
			}
		},
		30_000,
	);

	test.each(["corrupt", "corrupt-audio"] as const)(
		"never completes a multipart output whose source fails verification (%s)",
		async (fault) => {
			sourceFault = fault;
			const body = multipartMuxRequest(`multipart-unverified-${fault}`);
			const response = await app.fetch(
				mediaPostRequest("/video/mux-segments", body),
			);
			expect(response.status).toBe(200);
			const { jobId } = (await response.json()) as { jobId: string };
			try {
				const job = await waitForTerminalJob(jobId);
				expect(job.phase).toBe("error");
				expect(job.recordingVerification).toBeUndefined();
				const actions = multipartCallbacks.map(({ action }) => action);
				// Parts may already be uploaded while the check runs, but the object is never created.
				expect(actions).not.toContain("complete");
				expect(actions.at(-1)).toBe("abort");
			} finally {
				deleteJob(jobId);
			}
		},
		30_000,
	);

	test.each(["changed", "missing", "corrupt", "corrupt-audio"] as const)(
		"withholds upload and proof after a pinned source is %s",
		async (fault) => {
			sourceFault = fault;
			const body = fencedMuxRequest(`fenced-source-${fault}`);
			const response = await app.fetch(
				mediaPostRequest("/video/mux-segments", body),
			);
			expect(response.status).toBe(200);
			const { jobId } = (await response.json()) as { jobId: string };
			try {
				const job = await waitForTerminalJob(jobId);
				expect(job.phase).toBe("error");
				expect(job.errorCode).toBe(
					fault === "corrupt" || fault === "corrupt-audio"
						? "source-invalid"
						: `source-${fault}`,
				);
				expect(job.recordingVerification).toBeUndefined();
				expect(uploadConditions).toHaveLength(0);
				if (fault === "missing")
					expect(
						sourceReads.filter((read) =>
							read.path.endsWith("video-segment.m4s"),
						),
					).toHaveLength(3);
			} finally {
				deleteJob(jobId);
			}
		},
		30_000,
	);

	test("withholds proof for corrupt remote output while preserving the source failure distinction", async () => {
		corruptRecordingReadback = true;
		const response = await app.fetch(
			mediaPostRequest(
				"/video/mux-segments",
				fencedMuxRequest("fenced-corrupt-output"),
			),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("error");
			expect(job.errorCode).toBe("output-invalid");
			expect(job.recordingVerification).toBeUndefined();
			expect(uploadConditions).toEqual(["*"]);
		} finally {
			deleteJob(jobId);
		}
	}, 30_000);

	test("skips mux previews when the uploaded recording fails its remote check", async () => {
		corruptRecordingReadback = true;
		const body = {
			...fencedMuxRequest("mux-previews-corrupt"),
			thumbnailPresignedUrl: uploadUrl("mux-previews-corrupt.jpg"),
			previewGifPresignedUrl: uploadUrl("mux-previews-corrupt.gif"),
		};
		const response = await app.fetch(
			mediaPostRequest("/video/mux-segments", body),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("error");
			expect(job.errorCode).toBe("output-invalid");
			expect(uploadRequests).toEqual(["/uploads/mux-previews-corrupt.mp4"]);
		} finally {
			deleteJob(jobId);
		}
	}, 30_000);

	test("verifies the remuxed MP4 after B2 rejects the conditional PUT", async () => {
		const body = fencedMuxRequest("b2-mux");
		body.outputKey = `${body.userId}/${body.videoId}/.recording/outputs/${body.generation}/${body.attemptId}.mp4`;
		body.outputUpload.url = uploadUrl(body.outputKey);
		body.outputVerificationUrl = uploadUrl(body.outputKey);
		const path = new URL(body.outputUpload.url).pathname;
		const response = await app.fetch(
			mediaPostRequest("/video/mux-segments", body),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("complete");
			expect(uploadRequests).toEqual([path, path]);
			expect(uploadConditions).toEqual(["*", null]);
			const bytes = uploadedBytes(path);
			expectMp4(bytes);
			expect(job.recordingVerification).toMatchObject({
				fullDecode: true,
				objectIdentity: objectIdentity(bytes),
				outputKey: body.outputKey,
				outputSha256: createHash("sha256").update(bytes).digest("hex"),
				sourceProof: { sourcePreserved: true, audioVerified: true },
			});
		} finally {
			deleteJob(jobId);
		}
	});

	test("does not overwrite an existing immutable candidate", async () => {
		const original = new Uint8Array([1, 2, 3]);
		uploadedArtifacts.set("/uploads/fenced-existing.mp4", original);
		const response = await app.fetch(
			mediaPostRequest(
				"/video/mux-segments",
				fencedMuxRequest("fenced-existing"),
			),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("error");
			expect(job.recordingVerification).toBeUndefined();
			expect(uploadedBytes("/uploads/fenced-existing.mp4")).toEqual(original);
			expect(uploadConditions).toEqual(["*"]);
		} finally {
			deleteJob(jobId);
		}
	}, 30_000);

	test("rejects incomplete source inventories and conflicting attempt reuse before another upload", async () => {
		const body = fencedMuxRequest("fenced-validation");
		for (const invalid of [
			{ ...body, sourceObjects: body.sourceObjects.slice(1) },
			{ ...body, outputUpload: { type: "put", url: body.outputUpload.url } },
			{ ...body, outputVerificationUrl: undefined },
			{
				...body,
				outputUpload: {
					...multipartMuxRequest(body.videoId).outputUpload,
					generation: undefined,
				},
			},
			{
				...body,
				outputUpload: {
					...multipartMuxRequest(body.videoId).outputUpload,
					attemptId: "another-attempt",
				},
			},
		]) {
			expect(
				(await app.fetch(mediaPostRequest("/video/mux-segments", invalid)))
					.status,
			).toBe(400);
		}
		const response = await app.fetch(
			mediaPostRequest("/video/mux-segments", body),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			const conflict = await app.fetch(
				mediaPostRequest("/video/mux-segments", {
					...body,
					inventorySha256: "c".repeat(64),
				}),
			);
			expect(conflict.status).toBe(409);
			expect((await waitForTerminalJob(jobId)).phase).toBe("complete");
		} finally {
			deleteJob(jobId);
		}
	}, 30_000);

	test("checks real audio tracks through the route stack", async () => {
		const withAudioResponse = await app.fetch(
			mediaPostRequest("/audio/check", {
				videoUrl: fileUrl(TEST_VIDEO_WITH_AUDIO),
			}),
		);
		const noAudioResponse = await app.fetch(
			mediaPostRequest("/audio/check", {
				videoUrl: fileUrl(TEST_VIDEO_NO_AUDIO),
			}),
		);

		expect(withAudioResponse.status).toBe(200);
		expect(noAudioResponse.status).toBe(200);

		const withAudio = (await withAudioResponse.json()) as { hasAudio: boolean };
		const noAudio = (await noAudioResponse.json()) as { hasAudio: boolean };
		expect(withAudio.hasAudio).toBe(true);
		expect(noAudio.hasAudio).toBe(false);
	});

	test("extracts real audio through the non-streaming route", async () => {
		const response = await app.fetch(
			mediaPostRequest("/audio/extract", {
				videoUrl: fileUrl(TEST_VIDEO_WITH_AUDIO),
				stream: false,
			}),
		);

		expect(response.status).toBe(200);
		expect(response.headers.get("Content-Type")).toBe("audio/mpeg");
		expectMp3(await responseBytes(response));
	});

	test("probes and thumbnails a real video through the route stack", async () => {
		const probeResponse = await app.fetch(
			mediaPostRequest("/video/probe", {
				videoUrl: fileUrl(TEST_VIDEO_WITH_AUDIO),
			}),
		);
		expect(probeResponse.status).toBe(200);
		const probeData = (await probeResponse.json()) as {
			metadata: { videoCodec: string; audioCodec: string | null };
		};
		expect(probeData.metadata.videoCodec).toBe("h264");
		expect(probeData.metadata.audioCodec).toBe("aac");

		const thumbnailResponse = await app.fetch(
			mediaPostRequest("/video/thumbnail", {
				videoUrl: fileUrl(TEST_VIDEO_WITH_AUDIO),
				timestamp: 0.2,
				width: 160,
				height: 120,
				quality: 80,
			}),
		);
		expect(thumbnailResponse.status).toBe(200);
		expect(thumbnailResponse.headers.get("Content-Type")).toBe("image/jpeg");
		expectJpeg(await responseBytes(thumbnailResponse));
	});

	test("converts a real downloaded video through the route stack", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/convert", {
				videoUrl: fixtureUrl(),
				inputExtension: ".mp4",
			}),
		);

		expect(response.status).toBe(200);
		expect(response.headers.get("Content-Type")).toBe("video/mp4");
		const bytes = await responseBytes(response);
		expectMp4(bytes);

		const metadata = await probeBytesAsMp4(bytes, "converted.mp4");
		expect(metadata.videoCodec).toBe("h264");
		expect(metadata.audioCodec).toBe("aac");
		expect(metadata.duration).toBeGreaterThan(0);
	}, 60000);

	test("processes and uploads a real video job through the async route", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/process", {
				videoId: "real-process-video",
				userId: "real-process-user",
				videoUrl: fixtureUrl(),
				outputPresignedUrl: uploadUrl("process-output.mp4"),
				inputExtension: ".mp4",
				maxWidth: 160,
				maxHeight: 120,
				crf: 30,
				preset: "ultrafast",
			}),
		);

		expect(response.status).toBe(200);
		const data = (await response.json()) as { jobId: string };
		const job = await waitForTerminalJob(data.jobId);
		try {
			expect(job.phase).toBe("complete");
			expect(job.error).toBeUndefined();

			const bytes = uploadedBytes("/uploads/process-output.mp4");
			expectMp4(bytes);
			const metadata = await probeBytesAsMp4(bytes, "process-output.mp4");
			expect(metadata.videoCodec).toBe("h264");
			expect(metadata.audioCodec).toBe("aac");
			expect(metadata.width).toBeLessThanOrEqual(160);
			expect(metadata.height).toBeLessThanOrEqual(120);
		} finally {
			deleteJob(data.jobId);
		}
	}, 90000);

	test("refuses a source longer than the requested length before encoding it", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/process", {
				videoId: "length-limited-video",
				userId: "real-process-user",
				videoUrl: fixtureUrl(),
				outputPresignedUrl: uploadUrl("length-limited-output.mp4"),
				inputExtension: ".mp4",
				maxWidth: 160,
				maxHeight: 120,
				crf: 30,
				preset: "ultrafast",
				maxOutputSeconds: 0.5,
			}),
		);

		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		const job = await waitForTerminalJob(jobId);
		try {
			expect(job.phase).toBe("error");
			expect(job.error).toStartWith("media-length-limit-exceeded: ");
			expect(job.metadata?.duration).toBeGreaterThan(0.5);
			expect(uploadedArtifacts.has("/uploads/length-limited-output.mp4")).toBe(
				false,
			);
		} finally {
			deleteJob(jobId);
		}
	});

	test("processes a source within the requested length in full", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/process", {
				videoId: "length-allowed-video",
				userId: "real-process-user",
				videoUrl: fixtureUrl(),
				outputPresignedUrl: uploadUrl("length-allowed-output.mp4"),
				inputExtension: ".mp4",
				maxWidth: 160,
				maxHeight: 120,
				crf: 30,
				preset: "ultrafast",
				maxOutputSeconds: 330,
			}),
		);

		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		const job = await waitForTerminalJob(jobId);
		try {
			expect(job.phase).toBe("complete");
			const bytes = uploadedBytes("/uploads/length-allowed-output.mp4");
			const metadata = await probeBytesAsMp4(
				bytes,
				"length-allowed-output.mp4",
			);
			expect(metadata.duration).toBeGreaterThan(0.9);
		} finally {
			deleteJob(jobId);
		}
	});

	test("keeps a finished job answerable while its completion webhook is undelivered", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/process", {
				videoId: "undelivered-completion",
				userId: "real-process-user",
				videoUrl: fixtureUrl(),
				outputPresignedUrl: uploadUrl("undelivered-output.mp4"),
				webhookUrl: `${baseUrl}/unreachable-webhook`,
				inputExtension: ".mp4",
				maxWidth: 160,
				maxHeight: 120,
				crf: 30,
				preset: "ultrafast",
			}),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		const job = await waitForTerminalJob(jobId);
		// Timers set once the job has finished are collected and run at once,
		// standing in for the five minutes after which it used to be deleted.
		const afterFiveMinutes: (() => void)[] = [];
		const realSetTimeout = globalThis.setTimeout;
		const timers = spyOn(globalThis, "setTimeout").mockImplementation(((
			handler: (...args: unknown[]) => void,
			delay?: number,
			...args: unknown[]
		) => {
			if (delay === 5 * 60 * 1000)
				afterFiveMinutes.push(() => handler(...args));
			return realSetTimeout(handler, delay, ...args);
		}) as typeof setTimeout);
		try {
			expect(job.phase).toBe("complete");
			await job.webhookPromise;
			await Bun.sleep(100);
			expect(job.terminalWebhookAcknowledgedAt).toBeUndefined();
			for (const fire of afterFiveMinutes) fire();

			const readStatus = () =>
				app.fetch(
					new Request(`http://localhost/video/process/${jobId}/status`, {
						headers: AUTH_HEADERS,
					}),
				);
			const status = await readStatus();
			expect(status.status).toBe(200);
			expect(await status.json()).toMatchObject({
				jobId,
				phase: "complete",
				progress: 100,
			});

			job.terminalAt = Date.now() - 2 * 60 * 60 * 1000;
			cleanupExpiredJobs();
			expect((await readStatus()).status).toBe(200);
		} finally {
			timers.mockRestore();
			deleteJob(jobId);
		}
	}, 90000);

	test.each([403, 503])(
		"keeps a playable processed video when thumbnail storage returns %s",
		async (status) => {
			uploadFailures.set("/uploads/optional-thumbnail.jpg", status);
			const response = await app.fetch(
				mediaPostRequest("/video/process", {
					videoId: "optional-thumbnail",
					userId: "real-process-user",
					videoUrl: fixtureUrl(),
					outputPresignedUrl: uploadUrl("optional-thumbnail.mp4"),
					thumbnailPresignedUrl: uploadUrl("optional-thumbnail.jpg"),
					inputExtension: ".mp4",
				}),
			);
			expect(response.status).toBe(200);
			const { jobId } = (await response.json()) as { jobId: string };
			try {
				const job = await waitForTerminalJob(jobId);
				expect(job.phase).toBe("complete");
				expect(job.error).toBeUndefined();
				expect(fixtureReads).toEqual(["/fixtures/test-with-audio.mp4"]);
				expect(uploadRequests.filter((path) => path.endsWith(".mp4"))).toEqual([
					"/uploads/optional-thumbnail.mp4",
				]);
				expect(
					uploadRequests.filter((path) => path.endsWith(".jpg")),
				).toHaveLength(status === 403 ? 1 : 5);
				const output = join(tempDir, `optional-thumbnail-${status}.mp4`);
				await writeFile(
					output,
					uploadedBytes("/uploads/optional-thumbnail.mp4"),
				);
				execFileSync("ffmpeg", [
					"-v",
					"error",
					"-xerror",
					"-i",
					output,
					"-f",
					"null",
					"-",
				]);
				const metadata = await probeVideoFile(output);
				expect(metadata.videoCodec).toBe("h264");
				expect(metadata.audioCodec).toBe("aac");
			} finally {
				deleteJob(jobId);
			}
		},
		30_000,
	);

	test("recovers a saved output after preview failure without overwriting it", async () => {
		const thumbnail = spyOn(mediaVideo, "generateThumbnail").mockRejectedValue(
			new Error("Thumbnail decode interrupted"),
		);
		const jobs: string[] = [];
		try {
			const body = {
				videoId: "saved-loom-output",
				userId: "real-process-user",
				videoUrl: fixtureUrl(),
				outputPresignedUrl: uploadUrl("saved-output.mp4"),
				thumbnailPresignedUrl: uploadUrl("saved-output.jpg"),
				inputExtension: ".mp4",
				maxImportBytes: 10 * 1024 ** 3,
			};
			const first = await app.fetch(mediaPostRequest("/video/process", body));
			const firstJobId = ((await first.json()) as { jobId: string }).jobId;
			jobs.push(firstJobId);
			expect((await waitForTerminalJob(firstJobId)).phase).toBe("error");
			const original = Uint8Array.from(
				uploadedBytes("/uploads/saved-output.mp4"),
			);
			const second = await app.fetch(
				mediaPostRequest("/video/process", {
					...body,
					existingOutput: {
						url: uploadUrl("saved-output.mp4"),
						objectIdentity: objectIdentity(original),
						fileSize: original.byteLength,
					},
				}),
			);
			expect(second.status).toBe(200);
			const secondJobId = ((await second.json()) as { jobId: string }).jobId;
			jobs.push(secondJobId);
			expect((await waitForTerminalJob(secondJobId)).phase).toBe("complete");
			expect(uploadRequests.filter((path) => path.endsWith(".mp4"))).toEqual([
				"/uploads/saved-output.mp4",
			]);
			expect(uploadedBytes("/uploads/saved-output.mp4")).toEqual(original);
		} finally {
			thumbnail.mockRestore();
			for (const jobId of jobs) deleteJob(jobId);
		}
	}, 30_000);

	test("holds a saved output whose storage identity changed without overwriting it", async () => {
		const original = new Uint8Array(
			await Bun.file(TEST_VIDEO_WITH_AUDIO).arrayBuffer(),
		);
		uploadedArtifacts.set("/uploads/changed-output.mp4", original);
		const response = await app.fetch(
			mediaPostRequest("/video/process", {
				videoId: "changed-output",
				userId: "real-process-user",
				videoUrl: fixtureUrl(),
				outputPresignedUrl: uploadUrl("changed-output.mp4"),
				maxImportBytes: 10 * 1024 ** 3,
				existingOutput: {
					url: uploadUrl("changed-output.mp4"),
					objectIdentity: '"previous-identity"',
					fileSize: original.byteLength,
				},
			}),
		);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			expect((await waitForTerminalJob(jobId)).phase).toBe("error");
			expect(uploadRequests).toHaveLength(0);
			expect(uploadedBytes("/uploads/changed-output.mp4")).toEqual(original);
		} finally {
			deleteJob(jobId);
		}
	}, 30_000);

	test("still fails processing when the video output cannot be uploaded", async () => {
		uploadFailures.set("/uploads/failed-output.mp4", 403);
		const response = await app.fetch(
			mediaPostRequest("/video/process", {
				videoId: "failed-output",
				userId: "real-process-user",
				videoUrl: fixtureUrl(),
				outputPresignedUrl: uploadUrl("failed-output.mp4"),
				thumbnailPresignedUrl: uploadUrl("failed-output.jpg"),
				inputExtension: ".mp4",
			}),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("error");
			expect(job.error).toContain("403");
			expect(uploadRequests).toEqual(["/uploads/failed-output.mp4"]);
			expect(uploadedArtifacts.size).toBe(0);
		} finally {
			deleteJob(jobId);
		}
	}, 30_000);

	test.each(["output", "thumbnail"] as const)(
		"preserves cancellation during %s upload with one terminal webhook",
		async (stage) => {
			let started: (() => void) | undefined;
			const ready = new Promise<void>((resolve) => {
				started = resolve;
			});
			const upload = spyOn(
				mediaVideo,
				stage === "output" ? "uploadFileToS3" : "uploadToS3",
			).mockImplementation(
				(
					_data: unknown,
					_url: string,
					_contentType: string,
					signal?: AbortSignal,
				) => {
					if (!signal) throw new Error("Missing upload signal");
					return new Promise<never>((_resolve, reject) => {
						signal.addEventListener("abort", () => reject(signal.reason), {
							once: true,
						});
						started?.();
					});
				},
			);
			let jobId: string | undefined;
			try {
				const response = await app.fetch(
					mediaPostRequest("/video/process", {
						videoId: "cancelled-thumbnail",
						userId: "real-process-user",
						webhookUrl: `${baseUrl}/ignored-webhook`,
						videoUrl: fixtureUrl(),
						outputPresignedUrl: uploadUrl("cancelled-thumbnail.mp4"),
						thumbnailPresignedUrl: uploadUrl("cancelled-thumbnail.jpg"),
						inputExtension: ".mp4",
					}),
				);
				expect(response.status).toBe(200);
				jobId = ((await response.json()) as { jobId: string }).jobId;
				await withTimeout(ready, 10_000);
				const inputPath = getJob(jobId)?.inputTempFile?.path;
				if (!inputPath) throw new Error("Missing downloaded input");
				const cancelled = await app.fetch(
					mediaPostRequest(`/video/process/${jobId}/cancel`, {}),
				);
				expect(cancelled.status).toBe(200);
				await withTimeout(
					(async () => {
						while (await Bun.file(inputPath).exists()) await Bun.sleep(10);
					})(),
					5_000,
				);
				const job = await waitForTerminalJob(jobId);
				expect(job.phase).toBe("cancelled");
				expect(job.error).toBeUndefined();
				expect(
					webhookPhases.filter((phase) =>
						["complete", "cancelled", "error"].includes(phase),
					),
				).toEqual(["cancelled"]);
				expect(upload).toHaveBeenCalledTimes(1);
			} finally {
				if (jobId) {
					getJob(jobId)?.abortController?.abort();
					deleteJob(jobId);
				}
				upload.mockRestore();
			}
		},
		15_000,
	);

	test("keeps thumbnail decode failures fatal when the uploaded output is unverified", async () => {
		const thumbnail = spyOn(mediaVideo, "generateThumbnail").mockRejectedValue(
			new Error("FFmpeg produced empty thumbnail"),
		);
		let jobId: string | undefined;
		try {
			const response = await app.fetch(
				mediaPostRequest("/video/process", {
					videoId: "failed-thumbnail-decode",
					userId: "real-process-user",
					videoUrl: fixtureUrl(),
					outputPresignedUrl: uploadUrl("failed-thumbnail-decode.mp4"),
					thumbnailPresignedUrl: uploadUrl("failed-thumbnail-decode.jpg"),
					inputExtension: ".mp4",
				}),
			);
			expect(response.status).toBe(200);
			jobId = ((await response.json()) as { jobId: string }).jobId;
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("error");
			expect(job.error).toBe("FFmpeg produced empty thumbnail");
			expect(uploadRequests).toEqual(["/uploads/failed-thumbnail-decode.mp4"]);
		} finally {
			if (jobId) deleteJob(jobId);
			thumbnail.mockRestore();
		}
	}, 15_000);

	test("imports a real video and preserves the original bytes before processing", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/import", {
				videoId: "direct-import",
				userId: "import-owner",
				videoUrl: fixtureUrl(),
				sourcePresignedUrl: uploadUrl("import-original.mp4"),
				outputPresignedUrl: uploadUrl("import-output.mp4"),
				inputExtension: ".mp4",
				maxWidth: 160,
				maxHeight: 120,
				preset: "ultrafast",
			}),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("complete");
			expect(uploadedBytes("/uploads/import-original.mp4")).toEqual(
				new Uint8Array(await Bun.file(TEST_VIDEO_WITH_AUDIO).arrayBuffer()),
			);
			const metadata = await probeBytesAsMp4(
				uploadedBytes("/uploads/import-output.mp4"),
				"import-output.mp4",
			);
			expect(metadata.videoCodec).toBe("h264");
			expect(metadata.audioCodec).toBe("aac");
			expect(metadata.width).toBeLessThanOrEqual(160);
			expect([...uploadedArtifacts.keys()]).toEqual([
				"/uploads/import-original.mp4",
				"/uploads/import-output.mp4",
			]);
		} finally {
			deleteJob(jobId);
		}
	}, 90000);

	test("fails an import when the original cannot be saved without processing it", async () => {
		const process = spyOn(mediaVideo, "processVideo");
		const response = await app.fetch(
			mediaPostRequest("/video/import", {
				videoId: "failed-import",
				userId: "import-owner",
				videoUrl: fixtureUrl(),
				sourcePresignedUrl: `${baseUrl}/missing-original-destination`,
				outputPresignedUrl: uploadUrl("failed-import-output.mp4"),
				inputExtension: ".mp4",
			}),
		);
		expect(response.status).toBe(200);
		const { jobId } = (await response.json()) as { jobId: string };
		try {
			const job = await waitForTerminalJob(jobId);
			expect(job.phase).toBe("error");
			expect(process).not.toHaveBeenCalled();
			expect(uploadedArtifacts.size).toBe(0);
		} finally {
			deleteJob(jobId);
		}
	}, 90000);

	test("rejects imports that omit original storage", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/import", {
				videoId: "unsafe-import",
				userId: "import-owner",
				videoUrl: fixtureUrl(),
				outputPresignedUrl: uploadUrl("unsafe-import.mp4"),
			}),
		);
		expect(response.status).toBe(400);
	});

	test("retries transient segment downloads and completes a real mux job", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/mux-segments", {
				videoId: "real-mux-video",
				userId: "real-mux-user",
				outputPresignedUrl: uploadUrl("mux-output.mp4"),
				videoInitUrl: `${baseUrl}/fixtures/transient-no-audio.mp4`,
				videoSegmentUrls: [],
			}),
		);

		expect(response.status).toBe(200);
		const data = (await response.json()) as { jobId: string };
		const job = await waitForTerminalJob(data.jobId);
		try {
			expect(job.phase).toBe("complete");
			expect(job.error).toBeUndefined();
			expect(transientFixtureFailures).toBe(2);

			const bytes = uploadedBytes("/uploads/mux-output.mp4");
			expectMp4(bytes);
			const metadata = await probeBytesAsMp4(bytes, "mux-output.mp4");
			expect(metadata.videoCodec).toBe("h264");
			expect(metadata.audioCodec).toBeNull();
		} finally {
			deleteJob(data.jobId);
		}
	}, 90000);

	test("fails a mux job when a segment stays unavailable after retries", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/mux-segments", {
				videoId: "failed-segment-mux-video",
				userId: "failed-segment-mux-user",
				outputPresignedUrl: uploadUrl("failed-segment-output.mp4"),
				videoInitUrl: fixtureUrl("test-no-audio.mp4"),
				videoSegmentUrls: [
					`${baseUrl}/fixtures/permanent-unavailable.m4s`,
					`${baseUrl}/fixtures/slow-segment.m4s`,
				],
			}),
		);

		expect(response.status).toBe(200);
		const data = (await response.json()) as { jobId: string };
		const job = await waitForTerminalJob(data.jobId);
		try {
			expect(job.phase).toBe("error");
			expect(job.error).toContain("503");
			expect(permanentFixtureFailures).toBe(3);
			expect(slowFixtureCancellations).toBe(1);
			expect(uploadedArtifacts.has("/uploads/failed-segment-output.mp4")).toBe(
				false,
			);
		} finally {
			deleteJob(data.jobId);
		}
	}, 90000);

	test("cancels the other init download when one fails, before the job reports failure", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/mux-segments", {
				videoId: "failed-init-mux-video",
				userId: "failed-init-mux-user",
				outputPresignedUrl: uploadUrl("failed-init-output.mp4"),
				videoInitUrl: `${baseUrl}/fixtures/slow-segment.m4s`,
				videoSegmentUrls: [fixtureUrl("test-no-audio.mp4")],
				audioInitUrl: `${baseUrl}/fixtures/permanent-unavailable.m4s`,
				audioSegmentUrls: [fixtureUrl("test-no-audio.mp4")],
			}),
		);

		expect(response.status).toBe(200);
		const data = (await response.json()) as { jobId: string };
		const job = await waitForTerminalJob(data.jobId);
		try {
			expect(job.phase).toBe("error");
			expect(job.error).toContain("503");
			expect(slowFixtureCancellations).toBe(1);
			expect(uploadedArtifacts.has("/uploads/failed-init-output.mp4")).toBe(
				false,
			);
		} finally {
			deleteJob(data.jobId);
		}
	}, 90000);

	test("edits and uploads a real video job through the async route", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/edit", {
				videoId: "real-edit-video",
				userId: "real-edit-user",
				sourceUrl: fixtureUrl(),
				outputPresignedUrl: uploadUrl("edit-output.mp4"),
				outputVerificationUrl: uploadUrl("edit-output.mp4"),
				keepRanges: [
					{ start: 0, end: 0.4 },
					{ start: 0.55, end: 0.95 },
				],
			}),
		);

		expect(response.status).toBe(200);
		const data = (await response.json()) as { jobId: string };
		const job = await waitForTerminalJob(data.jobId);
		try {
			expect(job.phase).toBe("complete");
			expect(job.error).toBeUndefined();

			const bytes = uploadedBytes("/uploads/edit-output.mp4");
			expectMp4(bytes);
			const metadata = await probeBytesAsMp4(bytes, "edit-output.mp4");
			expect(metadata.videoCodec).toBe("h264");
			expect(metadata.audioCodec).toBe("aac");
			expect(metadata.duration).toBeGreaterThan(0.3);
			expect(metadata.duration).toBeLessThan(1.2);
		} finally {
			deleteJob(data.jobId);
		}
	}, 90000);

	test.each([
		["with sound", "test-with-audio.mp4"],
		["without sound", "test-no-audio.mp4"],
		["above 1080p", "restore-1440p-level-5.2.mp4"],
		["in 1080p at 120 fps", "restore-1080p-120fps-level-5.2.mp4"],
	])(
		"hands back the source %s unchanged when asked to copy it",
		async (_label, name) => {
			const path = restoreSourcePath(name);
			const { duration } = await probeVideoFile(path);
			const response = await app.fetch(
				mediaPostRequest("/video/edit", {
					videoId: "real-restore-video",
					userId: "real-restore-user",
					sourceUrl: fixtureUrl(name),
					outputPresignedUrl: uploadUrl(`restored-${name}`),
					outputVerificationUrl: uploadUrl(`restored-${name}`),
					thumbnailPresignedUrl: uploadUrl(`restored-${name}.jpg`),
					keepRanges: [{ start: 0, end: duration }],
					copySource: true,
				}),
			);

			expect(response.status).toBe(200);
			const data = (await response.json()) as { jobId: string };
			const job = await waitForTerminalJob(data.jobId);
			try {
				expect(job.error).toBeUndefined();
				expect(job.phase).toBe("complete");
				expect(job.metadata?.duration).toBe(duration);
				expect(
					Buffer.compare(
						uploadedBytes(`/uploads/restored-${name}`),
						await readFile(path),
					),
				).toBe(0);
				expectJpeg(uploadedBytes(`/uploads/restored-${name}.jpg`));

				expect(await waitForDrain(2_000)).toBe(true);
				expect(job.outputTempFile).toBeDefined();
				expect(existsSync(job.outputTempFile?.path ?? "")).toBe(false);
			} finally {
				deleteJob(data.jobId);
			}
		},
	);

	test.each([
		["keeps less than the source", "test-with-audio.mp4", [[0, 0.4]]],
		["starts after the source does", "test-with-audio.mp4", [[0.1, 1]]],
		[
			"leaves out the middle",
			"test-with-audio.mp4",
			[
				[0, 0.4],
				[0.6, 1],
			],
		],
		["is for a WebM file", "chrome.webm", [[0, 1]]],
		["is for a QuickTime file", "restore-quicktime.mov", [[0, 1]]],
		["is for an MP4 without H.264", "restore-vp9.mp4", [[0, 1]]],
		["is for an MP4 without AAC", "restore-opus.mp4", [[0, 1]]],
		["is for 10-bit H.264", "restore-10-bit.mp4", [[0, 1]]],
		["is for 4:2:2 H.264", "restore-422.mp4", [[0, 1]]],
		[
			"is for H.264 above the level phones play",
			"restore-level-5.2.mp4",
			[[0, 1]],
		],
		[
			"is for portrait H.264 above the level phones play",
			"restore-portrait-level-5.2.mp4",
			[[0, 1]],
		],
		[
			"is for 720p H.264 at 120 fps above the level phones play",
			"restore-720p-120fps-level-5.2.mp4",
			[[0, 1]],
		],
		[
			"is for a source faster than a render",
			"restore-1080p-240fps-level-5.2.mp4",
			[[0, 1]],
		],
	])("still renders a copy request that %s", async (_label, name, ranges) => {
		const sourcePath = restoreSourcePath(name);
		const hasAudio = (await probeVideoFile(sourcePath)).audioChannels !== null;
		const response = await app.fetch(
			mediaPostRequest("/video/edit", {
				videoId: "rendered-restore-video",
				userId: "rendered-restore-user",
				sourceUrl: fixtureUrl(name),
				outputPresignedUrl: uploadUrl("rendered-restore.mp4"),
				outputVerificationUrl: uploadUrl("rendered-restore.mp4"),
				keepRanges: ranges.map(([start, end]) => ({ start, end })),
				copySource: true,
			}),
		);

		expect(response.status).toBe(200);
		const data = (await response.json()) as { jobId: string };
		const job = await waitForTerminalJob(data.jobId);
		try {
			expect(job.error).toBeUndefined();
			expect(job.phase).toBe("complete");
			expect(
				Buffer.compare(
					uploadedBytes("/uploads/rendered-restore.mp4"),
					await readFile(sourcePath),
				),
			).not.toBe(0);
			expect(job.metadata?.videoCodec).toBe("h264");
			expect(job.metadata?.audioCodec).toBe(hasAudio ? "aac" : null);
		} finally {
			deleteJob(data.jobId);
		}
	});

	test("fails an edit job when uploaded video verification sees stale bytes", async () => {
		const response = await app.fetch(
			mediaPostRequest("/video/edit", {
				videoId: "stale-edit-video",
				userId: "stale-edit-user",
				sourceUrl: fixtureUrl(),
				outputPresignedUrl: uploadUrl("stale-edit-output.mp4"),
				outputVerificationUrl: uploadUrl("stale-edit-output.mp4"),
				keepRanges: [{ start: 0, end: 0.1 }],
			}),
		);

		expect(response.status).toBe(200);
		const data = (await response.json()) as { jobId: string };
		const job = await waitForTerminalJob(data.jobId);
		try {
			expect(job.phase).toBe("error");
			expect(job.error).toContain("Uploaded video duration mismatch");
		} finally {
			deleteJob(data.jobId);
		}
	}, 90000);
});
