import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import type appType from "../../app";
import { uploadToS3 } from "../../lib/media-video";

const SECRET = "test-secret";

let app: typeof appType;
let jobManager: typeof import("../../lib/job-manager");
let server: ReturnType<typeof Bun.serve>;
let baseUrl = "";
const received: { cacheControl: string | null; contentType: string | null }[] =
	[];

beforeAll(async () => {
	process.env.MEDIA_SERVER_WEBHOOK_SECRET = SECRET;
	process.env.MEDIA_SERVER_MAX_CONCURRENT_VIDEO_PROCESSES = "4";
	app = (await import("../../app")).default;
	jobManager = await import("../../lib/job-manager");
	server = Bun.serve({
		hostname: "127.0.0.1",
		port: 0,
		async fetch(request) {
			await request.arrayBuffer();
			received.push({
				cacheControl: request.headers.get("cache-control"),
				contentType: request.headers.get("content-type"),
			});
			return new Response(null, { status: 200, headers: { ETag: '"x"' } });
		},
	});
	baseUrl = `http://127.0.0.1:${server.port}`;
});

afterAll(() => {
	server?.stop(true);
});

describe("bulk ladder admission", () => {
	test("leaves the last video slot to other work", async () => {
		const { effectiveMax } = jobManager.getSystemResources();
		if (effectiveMax <= 1) {
			console.warn(
				`[test] ${effectiveMax} slot here, a bulk ladder takes the only one`,
			);
			return;
		}
		const held = Array.from(
			{ length: effectiveMax - 1 },
			(_, index) => `bulk-held-${index}`,
		);
		for (const jobId of held) jobManager.createJob(jobId, "other", "user-1");
		try {
			const response = await app.request("/video/ladder", {
				method: "POST",
				headers: {
					"Content-Type": "application/json",
					"x-media-server-secret": SECRET,
				},
				body: JSON.stringify({
					videoId: "video-1",
					userId: "user-1",
					videoUrl: `${baseUrl}/source.mp4`,
					priority: "bulk",
					uploads: { "master.m3u8": `${baseUrl}/master.m3u8` },
				}),
			});
			expect(response.status).toBe(503);
			expect(response.headers.get("retry-after")).not.toBeNull();
		} finally {
			for (const jobId of held) jobManager.deleteJob(jobId);
		}
	});
});

describe("output upload caching", () => {
	test("sends the requested Cache-Control with the upload", async () => {
		await uploadToS3(
			new Uint8Array([1, 2, 3]),
			`${baseUrl}/master.m3u8`,
			"application/vnd.apple.mpegurl",
			undefined,
			"public, max-age=31536000, immutable",
		);
		expect(received.at(-1)).toEqual({
			cacheControl: "public, max-age=31536000, immutable",
			contentType: "application/vnd.apple.mpegurl",
		});
	});

	test("sends no Cache-Control unless one is requested", async () => {
		await uploadToS3(new Uint8Array([1]), `${baseUrl}/a.jpg`, "image/jpeg");
		expect(received.at(-1)?.cacheControl).toBeNull();
	});
});
