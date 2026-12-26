import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
	mkdirSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	symlinkSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { probeVideoFile } from "../../lib/media-probe";
import { planSpeculativeProcess } from "../../lib/media-video";
import {
	processVideoOptionsFor,
	runProgressivePrefetch,
	startSpeculativeEncoder,
	takeSpeculativeOutput,
} from "../../lib/progressive-prefetch";
import {
	multipartObjectEtag,
	ProgressiveSourceUnavailableError,
	readProgressiveSource,
} from "../../lib/progressive-source";
import { validateVideoInput } from "../../lib/video-input-validation";
import { prefetchesToCancel } from "../../routes/video";

const PART_BYTES = 192 * 1024;

interface Upload {
	parts: Uint8Array[];
	visible: number;
	completed: boolean;
	aborted: boolean;
	missesBeforeNext: number;
}

let server: ReturnType<typeof Bun.serve>;
let directory: string;
let source: Uint8Array;
let sourceParts: Uint8Array[];
const uploads = new Map<string, Upload>();
const objects = new Map<string, Uint8Array>();
const cancelSeen = Promise.withResolvers<void>();
let cancelReads = 0;
let finalWrites = 0;

function md5Etag(bytes: Uint8Array) {
	return `"${createHash("md5").update(bytes).digest("hex")}"`;
}

function s3Error(code: string, status = 404) {
	return new Response(`<Error><Code>${code}</Code></Error>`, {
		status,
		headers: { "Content-Type": "application/xml" },
	});
}

// Parts become visible one at a time: a part is missing for one read, then
// present, the way a part looks while it is still being uploaded. Once every
// part is visible the next miss completes the upload.
function servePart(upload: Upload, partNumber: number, range: string | null) {
	if (upload.aborted) return s3Error("NoSuchUpload");
	if (partNumber > upload.visible) {
		if (partNumber === upload.visible + 1) {
			upload.missesBeforeNext--;
			if (upload.missesBeforeNext < 0) {
				if (upload.visible < upload.parts.length) upload.visible++;
				else upload.completed = true;
				upload.missesBeforeNext = 1;
			}
		}
		return s3Error("NoSuchPart");
	}
	const bytes = upload.parts[partNumber - 1] as Uint8Array;
	const status = upload.completed ? "COMPLETED" : "IN_PROGRESS";
	const headers = {
		ETag: md5Etag(bytes),
		"x-amz-multipart-upload-status": status,
	};
	if (range === "bytes=0-0")
		return new Response(bytes.slice(0, 1), { status: 206, headers });
	return new Response(bytes.slice(), { headers });
}

function partUrls(uploadId: string, count = 64) {
	return Array.from(
		{ length: count },
		(_, index) =>
			`${server.url}source?part&partNumber=${index + 1}&uploadId=${uploadId}`,
	);
}

function startUpload(uploadId: string, parts = sourceParts) {
	uploads.set(uploadId, {
		parts,
		visible: 0,
		completed: false,
		aborted: false,
		missesBeforeNext: 1,
	});
}

beforeAll(() => {
	directory = mkdtempSync(join(tmpdir(), "progressive-prefetch-"));
	const fixture = join(directory, "recording.webm");
	execFileSync("ffmpeg", [
		"-hide_banner",
		"-loglevel",
		"error",
		"-f",
		"lavfi",
		"-i",
		"testsrc2=size=320x240:rate=30",
		"-f",
		"lavfi",
		"-i",
		"sine=frequency=440:sample_rate=48000",
		"-t",
		"4",
		"-c:v",
		"libvpx-vp9",
		"-deadline",
		"realtime",
		"-cpu-used",
		"8",
		"-b:v",
		"600k",
		"-c:a",
		"libopus",
		"-live",
		"1",
		"-f",
		"webm",
		fixture,
	]);
	source = new Uint8Array(readFileSync(fixture));
	sourceParts = [];
	for (let offset = 0; offset < source.byteLength; offset += PART_BYTES)
		sourceParts.push(source.slice(offset, offset + PART_BYTES));

	server = Bun.serve({
		hostname: "127.0.0.1",
		port: 0,
		async fetch(request) {
			const url = new URL(request.url);
			if (url.pathname === "/source") {
				const upload = uploads.get(url.searchParams.get("uploadId") ?? "");
				if (!upload) return s3Error("NoSuchUpload");
				return servePart(
					upload,
					Number(url.searchParams.get("partNumber")),
					request.headers.get("range"),
				);
			}
			if (url.pathname === "/stalled/manifest.json")
				return new Promise<Response>(() => {});
			if (request.method === "PUT") {
				objects.set(url.pathname, new Uint8Array(await request.arrayBuffer()));
				if (url.pathname === "/cancel-running/manifest.json")
					objects.set("/cancel-running/cancel", new Uint8Array([1]));
				if (
					url.pathname === "/cancel-finishing/manifest.json" &&
					manifest(url.pathname)?.state === "ready"
				) {
					objects.set("/cancel-finishing/cancel", new Uint8Array([1]));
					finalWrites++;
					await cancelSeen.promise;
					return s3Error("InternalError", 500);
				}
				return new Response(null, {
					headers: { ETag: '"stored"' },
				});
			}
			const object = objects.get(url.pathname);
			if (object && url.pathname === "/cancel-finishing/cancel") {
				cancelReads++;
				if (cancelReads === 5) cancelSeen.resolve();
			}
			return object
				? new Response(object.slice(), { headers: { ETag: '"stored"' } })
				: s3Error("NoSuchKey");
		},
	});
});

afterAll(() => {
	server.stop(true);
	rmSync(directory, { recursive: true, force: true });
});

function manifest(path: string) {
	const bytes = objects.get(path);
	return bytes ? JSON.parse(new TextDecoder().decode(bytes)) : null;
}

async function downloadedSource(bytes: Uint8Array, name: string) {
	const path = join(directory, name);
	writeFileSync(path, bytes);
	return { path, metadata: await probeVideoFile(path) };
}

describe("readProgressiveSource", () => {
	test("reads parts in order as they appear and ends when the upload completes", async () => {
		startUpload("read-all");
		const seen: number[] = [];
		const result = await readProgressiveSource({
			partUrls: partUrls("read-all"),
			signal: AbortSignal.timeout(4_000),
			maxBytes: source.byteLength,
			pollIntervalMs: 1,
			onPart: async (_bytes, part) => {
				seen.push(part.partNumber);
			},
		});
		expect(seen).toEqual(sourceParts.map((_, index) => index + 1));
		expect(result.totalBytes).toBe(source.byteLength);
		expect(result.objectEtag).toBe(
			multipartObjectEtag(sourceParts.map((part) => ({ etag: md5Etag(part) }))),
		);
	});

	test("names the object the way S3 names a multipart upload", () => {
		const first = new Uint8Array([1, 2, 3]);
		const second = new Uint8Array([4, 5]);
		const expected = createHash("md5")
			.update(
				Buffer.concat([
					createHash("md5").update(first).digest(),
					createHash("md5").update(second).digest(),
				]),
			)
			.digest("hex");
		expect(
			multipartObjectEtag([
				{ etag: md5Etag(first) },
				{ etag: md5Etag(second) },
			]),
		).toBe(`"${expected}-2"`);
	});

	test("refuses a part larger than a recording part before keeping it", async () => {
		startUpload("oversized");
		const error = await readProgressiveSource({
			partUrls: partUrls("oversized"),
			signal: AbortSignal.timeout(4_000),
			maxBytes: source.byteLength,
			maxPartBytes: PART_BYTES - 1,
			pollIntervalMs: 1,
			onPart: async () => {},
		}).catch((caught: unknown) => caught);
		expect(error).toBeInstanceOf(ProgressiveSourceUnavailableError);
		expect((error as ProgressiveSourceUnavailableError).reason).toBe(
			"part too large",
		);
	});

	test("stops when the upload is abandoned", async () => {
		startUpload("abandoned");
		const upload = uploads.get("abandoned") as Upload;
		const read = readProgressiveSource({
			partUrls: partUrls("abandoned"),
			signal: AbortSignal.timeout(4_000),
			maxBytes: source.byteLength,
			pollIntervalMs: 1,
			onPart: async (_bytes, part) => {
				if (part.partNumber === 1) upload.aborted = true;
			},
		});
		const error = await read.catch((caught: unknown) => caught);
		expect(error).toBeInstanceOf(ProgressiveSourceUnavailableError);
		expect((error as ProgressiveSourceUnavailableError).reason).toBe(
			"NoSuchUpload",
		);
	});
});

describe("progressive prefetch", () => {
	test("encodes during the upload and hands the job the same encode it would run", async () => {
		startUpload("prefetch");
		const outcome = await runProgressivePrefetch(
			{
				videoId: "video-prefetch",
				userId: "user",
				inputExtension: ".webm",
				partUrls: partUrls("prefetch"),
				outputPresignedUrl: `${server.url}prefetch/output.mp4`,
				manifestPresignedUrl: `${server.url}prefetch/manifest.json`,
			},
			AbortSignal.timeout(4_000),
			{ pollIntervalMs: 1 },
		);
		expect(outcome.outcome).toBe("ready");
		expect(outcome.parts).toBe(sourceParts.length);
		expect(manifest("/prefetch/manifest.json")?.state).toBe("ready");
		expect(manifest("/prefetch/manifest.json")?.sourceCondition).toBe("clean");

		const downloaded = await downloadedSource(source, "prefetch.webm");
		const options = processVideoOptionsFor({});
		const plan = await planSpeculativeProcess(
			downloaded.path,
			downloaded.metadata,
			options,
			"<output>",
		);
		expect(plan?.key).toBe(manifest("/prefetch/manifest.json")?.planKey);

		const taken = await takeSpeculativeOutput({
			lookup: {
				manifestUrl: `${server.url}prefetch/manifest.json`,
				outputUrl: `${server.url}prefetch/output.mp4`,
			},
			sourcePath: downloaded.path,
			processingInputPath: downloaded.path,
			metadata: downloaded.metadata,
			options,
			signal: AbortSignal.timeout(4_000),
		});
		expect(taken.outcome).toBe("hit");
		expect(taken.sourceCondition).toBe("clean");
		const encoded = await probeVideoFile(taken.output?.path as string);
		expect(encoded.videoCodec).toBe("h264");
		expect(encoded.audioCodec).toBe("aac");
		expect(Math.abs(encoded.duration - 4)).toBeLessThan(0.5);
		await taken.output?.cleanup();
	});

	test("leaves the job to encode when the downloaded source differs", async () => {
		const changed = source.slice();
		changed[changed.byteLength - 10] =
			(changed[changed.byteLength - 10] ?? 0) ^ 1;
		const downloaded = await downloadedSource(changed, "changed.webm");
		const taken = await takeSpeculativeOutput({
			lookup: {
				manifestUrl: `${server.url}prefetch/manifest.json`,
				outputUrl: `${server.url}prefetch/output.mp4`,
			},
			sourcePath: downloaded.path,
			processingInputPath: downloaded.path,
			metadata: downloaded.metadata,
			options: processVideoOptionsFor({}),
			signal: AbortSignal.timeout(4_000),
		});
		expect(taken.outcome).toBe("source-mismatch");
		expect(taken.output).toBeNull();
	});

	test("leaves the job to encode when the job would plan a different encode", async () => {
		const downloaded = await downloadedSource(source, "smaller.webm");
		const taken = await takeSpeculativeOutput({
			lookup: {
				manifestUrl: `${server.url}prefetch/manifest.json`,
				outputUrl: `${server.url}prefetch/output.mp4`,
			},
			sourcePath: downloaded.path,
			processingInputPath: downloaded.path,
			metadata: downloaded.metadata,
			options: processVideoOptionsFor({ crf: 30 }),
			signal: AbortSignal.timeout(4_000),
		});
		expect(taken.outcome).toBe("plan-mismatch");
	});

	test("reports no prefetch when none ran", async () => {
		const downloaded = await downloadedSource(source, "none.webm");
		const taken = await takeSpeculativeOutput({
			lookup: {
				manifestUrl: `${server.url}missing/manifest.json`,
				outputUrl: `${server.url}missing/output.mp4`,
			},
			sourcePath: downloaded.path,
			processingInputPath: downloaded.path,
			metadata: downloaded.metadata,
			options: processVideoOptionsFor({}),
			signal: AbortSignal.timeout(4_000),
		});
		expect(taken.outcome).toBe("none");
	});

	test("gives up on a manifest read that stalls", async () => {
		const downloaded = await downloadedSource(source, "stalled.webm");
		const error = await takeSpeculativeOutput({
			lookup: {
				manifestUrl: `${server.url}stalled/manifest.json`,
				outputUrl: `${server.url}stalled/output.mp4`,
			},
			sourcePath: downloaded.path,
			processingInputPath: downloaded.path,
			metadata: downloaded.metadata,
			options: processVideoOptionsFor({}),
			signal: AbortSignal.timeout(4_000),
			manifestTimeoutMs: 50,
		}).catch((caught: unknown) => caught);
		expect((error as Error).name).toBe("TimeoutError");
	});

	test("records a failed prefetch when the upload is abandoned", async () => {
		startUpload("prefetch-abandoned");
		const upload = uploads.get("prefetch-abandoned") as Upload;
		upload.aborted = true;
		const outcome = await runProgressivePrefetch(
			{
				videoId: "video-abandoned",
				userId: "user",
				inputExtension: ".webm",
				partUrls: partUrls("prefetch-abandoned"),
				outputPresignedUrl: `${server.url}abandoned/output.mp4`,
				manifestPresignedUrl: `${server.url}abandoned/manifest.json`,
			},
			AbortSignal.timeout(4_000),
			{ pollIntervalMs: 1 },
		);
		expect(outcome.outcome).toBe("failed");
		expect(manifest("/abandoned/manifest.json")).toEqual({
			state: "failed",
			reason: "NoSuchUpload",
		});
		const downloaded = await downloadedSource(source, "abandoned.webm");
		const taken = await takeSpeculativeOutput({
			lookup: {
				manifestUrl: `${server.url}abandoned/manifest.json`,
				outputUrl: `${server.url}abandoned/output.mp4`,
			},
			sourcePath: downloaded.path,
			processingInputPath: downloaded.path,
			metadata: downloaded.metadata,
			options: processVideoOptionsFor({}),
			signal: AbortSignal.timeout(4_000),
		});
		expect(taken.outcome).toBe("failed");
	});
});

describe("cancelled prefetch", () => {
	function run(name: string) {
		return runProgressivePrefetch(
			{
				videoId: name,
				userId: "user",
				inputExtension: ".webm",
				partUrls: partUrls(name),
				outputPresignedUrl: `${server.url}${name}/output.mp4`,
				manifestPresignedUrl: `${server.url}${name}/manifest.json`,
				cancelPresignedUrl: `${server.url}${name}/cancel`,
			},
			AbortSignal.timeout(4_000),
			{ pollIntervalMs: 1, cancelCheckIntervalMs: 1 },
		);
	}

	test("writes nothing when it was cancelled before it started", async () => {
		startUpload("cancel-early");
		objects.set("/cancel-early/cancel", new Uint8Array([1]));
		expect(await run("cancel-early")).toMatchObject({
			outcome: "failed",
			reason: "cancelled",
		});
		expect(manifest("/cancel-early/manifest.json")).toBeNull();
		expect(objects.has("/cancel-early/output.mp4")).toBe(false);
	});

	test("stops a running prefetch and leaves a final manifest", async () => {
		startUpload("cancel-running");
		const upload = uploads.get("cancel-running") as Upload;
		upload.visible = 1;
		upload.missesBeforeNext = Number.POSITIVE_INFINITY;
		expect(await run("cancel-running")).toMatchObject({
			outcome: "failed",
			reason: "cancelled",
		});
		expect(manifest("/cancel-running/manifest.json")).toEqual({
			state: "failed",
			reason: "cancelled",
		});
		expect(objects.has("/cancel-running/output.mp4")).toBe(false);
	});
});

test("a cancel during the final write stops it without a retry or a failed manifest", async () => {
	startUpload("cancel-finishing");
	const outcome = await runProgressivePrefetch(
		{
			videoId: "cancel-finishing",
			userId: "user",
			inputExtension: ".webm",
			partUrls: partUrls("cancel-finishing"),
			outputPresignedUrl: `${server.url}cancel-finishing/output.mp4`,
			manifestPresignedUrl: `${server.url}cancel-finishing/manifest.json`,
			cancelPresignedUrl: `${server.url}cancel-finishing/cancel`,
		},
		AbortSignal.timeout(4_000),
		{ pollIntervalMs: 1, cancelCheckIntervalMs: 1 },
	);
	expect(cancelReads).toBeGreaterThan(0);
	expect(outcome).toMatchObject({ outcome: "failed", reason: "cancelled" });
	expect(finalWrites).toBe(1);
	expect(manifest("/cancel-finishing/manifest.json")?.state).toBe("ready");
});

test("fails instead of waiting on its input when ffmpeg cannot start", async () => {
	const { path } = await downloadedSource(source, "never-starts.webm");
	const request = {
		videoId: "never-starts",
		userId: "user",
		partUrls: partUrls("never-starts", 1),
		outputPresignedUrl: `${server.url}never-starts/output.mp4`,
		manifestPresignedUrl: `${server.url}never-starts/manifest.json`,
	};
	const bin = join(directory, "only-ffprobe");
	mkdirSync(bin);
	symlinkSync(Bun.which("ffprobe") as string, join(bin, "ffprobe"));
	const searchPath = process.env.PATH;
	process.env.PATH = bin;
	try {
		await expect(
			startSpeculativeEncoder(path, request, AbortSignal.timeout(4_000)),
		).rejects.toThrow("ffmpeg");
	} finally {
		process.env.PATH = searchPath;
	}
});

describe("validateVideoInput on a stream", () => {
	function streamOf(bytes: Uint8Array) {
		return new ReadableStream<Uint8Array>({
			start(controller) {
				for (let offset = 0; offset < bytes.byteLength; offset += PART_BYTES)
					controller.enqueue(bytes.slice(offset, offset + PART_BYTES));
				controller.close();
			},
		});
	}

	test("reaches the verdict the file decode reaches", async () => {
		const damaged = source.slice();
		for (let offset = 40_000; offset < 40_400; offset++) damaged[offset] = 0;
		const damagedPath = join(directory, "damaged.webm");
		writeFileSync(damagedPath, damaged);
		const cleanPath = join(directory, "clean.webm");
		writeFileSync(cleanPath, source);

		expect(await validateVideoInput(streamOf(source))).toBe(
			await validateVideoInput(cleanPath),
		);
		expect(await validateVideoInput(streamOf(damaged))).toBe(
			await validateVideoInput(damagedPath),
		);
		expect(await validateVideoInput(damagedPath)).toBe("damaged");
	});
});

describe("prefetchesToCancel", () => {
	const following = { id: "following", sourceComplete: false };
	const finishing = { id: "finishing", sourceComplete: true };

	test("leaves every prefetch running on a worker with room", () => {
		expect(
			prefetchesToCancel([following, finishing], {
				draining: false,
				full: false,
			}),
		).toEqual([]);
	});

	test("cancels only prefetches still following a recording on a full worker", () => {
		expect(
			prefetchesToCancel([following, finishing], {
				draining: false,
				full: true,
			}),
		).toEqual([following]);
	});

	test("cancels every prefetch on a draining worker", () => {
		expect(
			prefetchesToCancel([following, finishing], {
				draining: true,
				full: false,
			}),
		).toEqual([following, finishing]);
	});
});
