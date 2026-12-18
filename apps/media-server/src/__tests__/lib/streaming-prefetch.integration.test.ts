import {
	afterAll,
	afterEach,
	beforeAll,
	describe,
	expect,
	test,
} from "bun:test";
import { execFileSync } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { downloadVideoToTemp } from "../../lib/media-video";
import { downloadToFile, Semaphore } from "../../loom-importer/fetch";

const previousStreamingHosts = process.env.MEDIA_SERVER_STREAMING_HOSTS;
const previousInternalHosts = process.env.MEDIA_SERVER_INTERNAL_MEDIA_HOSTS;

function streamHash(path: string): string {
	return execFileSync(
		"ffmpeg",
		["-v", "error", "-i", path, "-c", "copy", "-f", "streamhash", "-"],
		{ encoding: "utf8" },
	).trim();
}

describe("downloadStreamingVideoToTemp prefetch", () => {
	let fixtureDir: string;

	beforeAll(async () => {
		fixtureDir = await mkdtemp(join(tmpdir(), "cap-stream-prefetch-"));
		execFileSync("ffmpeg", [
			"-hide_banner",
			"-loglevel",
			"error",
			"-y",
			"-f",
			"lavfi",
			"-i",
			"testsrc2=size=64x64:rate=10",
			"-f",
			"lavfi",
			"-i",
			"sine=frequency=440:sample_rate=48000",
			"-t",
			"4",
			"-c:v",
			"libx264",
			"-preset",
			"ultrafast",
			"-g",
			"10",
			"-keyint_min",
			"10",
			"-sc_threshold",
			"0",
			"-c:a",
			"aac",
			"-f",
			"hls",
			"-hls_time",
			"1",
			"-hls_list_size",
			"0",
			"-hls_segment_filename",
			join(fixtureDir, "segment%d.ts"),
			join(fixtureDir, "index.m3u8"),
		]);
	});

	afterEach(() => {
		if (previousStreamingHosts === undefined) {
			delete process.env.MEDIA_SERVER_STREAMING_HOSTS;
		} else {
			process.env.MEDIA_SERVER_STREAMING_HOSTS = previousStreamingHosts;
		}
		if (previousInternalHosts === undefined) {
			delete process.env.MEDIA_SERVER_INTERNAL_MEDIA_HOSTS;
		} else {
			process.env.MEDIA_SERVER_INTERNAL_MEDIA_HOSTS = previousInternalHosts;
		}
	});

	afterAll(async () => {
		await rm(fixtureDir, { recursive: true, force: true });
	});

	test("prefetches HLS segments concurrently when host is only in MEDIA_SERVER_STREAMING_HOSTS", async () => {
		process.env.MEDIA_SERVER_STREAMING_HOSTS = "127.0.0.1";
		process.env.MEDIA_SERVER_INTERNAL_MEDIA_HOSTS = "";

		const gate = Promise.withResolvers<void>();
		let inFlight = 0;
		let peakInFlight = 0;
		const server = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			async fetch(request) {
				const name = new URL(request.url).pathname.slice(1);
				if (name === "index.m3u8") {
					return new Response(Bun.file(join(fixtureDir, name)));
				}
				if (/^segment\d+\.ts$/.test(name)) {
					inFlight++;
					peakInFlight = Math.max(peakInFlight, inFlight);
					if (peakInFlight >= 2) gate.resolve();
					await gate.promise;
					inFlight--;
					return new Response(Bun.file(join(fixtureDir, name)));
				}
				return new Response(null, { status: 404 });
			},
		});

		try {
			const handle = await downloadVideoToTemp(
				`${server.url}index.m3u8`,
				".m3u8",
			);
			try {
				expect(peakInFlight).toBeGreaterThanOrEqual(2);
				expect(Bun.file(handle.path).size).toBeGreaterThan(0);
				const directMkv = join(fixtureDir, "direct.mkv");
				execFileSync("ffmpeg", [
					"-v",
					"error",
					"-y",
					"-i",
					join(fixtureDir, "index.m3u8"),
					"-map",
					"0",
					"-c",
					"copy",
					directMkv,
				]);
				expect(streamHash(handle.path)).toBe(streamHash(directMkv));
			} finally {
				await handle.cleanup();
			}
		} finally {
			server.stop(true);
		}
	});

	test("fails instead of skipping when an HLS segment returns 404", async () => {
		process.env.MEDIA_SERVER_STREAMING_HOSTS = "127.0.0.1";
		const server = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			fetch(request) {
				const name = new URL(request.url).pathname.slice(1);
				if (name === "index.m3u8" || name === "segment0.ts") {
					return new Response(Bun.file(join(fixtureDir, name)));
				}
				return new Response(null, { status: 404 });
			},
		});

		try {
			await expect(
				downloadVideoToTemp(`${server.url}index.m3u8`, ".m3u8"),
			).rejects.toThrow("404");
		} finally {
			server.stop(true);
		}
	});

	test("skips HLS prefetch for generic DASH .mpd manifests", async () => {
		process.env.MEDIA_SERVER_STREAMING_HOSTS = "127.0.0.1";
		const requestedPaths: string[] = [];
		const mpd = [
			'<?xml version="1.0" encoding="utf-8"?>',
			'<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT1S">',
			'<Period><AdaptationSet mimeType="audio/mp4"><Representation id="1" bandwidth="64000"/></AdaptationSet></Period>',
			"</MPD>",
		].join("\n");
		const server = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			fetch(request) {
				const pathname = new URL(request.url).pathname;
				requestedPaths.push(pathname);
				if (pathname === "/manifest.mpd") {
					return new Response(mpd, {
						headers: { "Content-Type": "application/dash+xml" },
					});
				}
				return new Response(null, { status: 404 });
			},
		});

		try {
			await expect(
				downloadVideoToTemp(`${server.url}manifest.mpd`, ".mpd"),
			).rejects.toThrow(/FFmpeg exited/);
			expect(requestedPaths).toEqual(["/manifest.mpd", "/manifest.mpd"]);
		} finally {
			server.stop(true);
		}
	});

	test("rolls back onBytes when a segment download retries after truncation", async () => {
		const payload = Buffer.alloc(1024, 7);
		let attempts = 0;
		const server = createServer((socket) => {
			socket.once("data", () => {
				attempts++;
				if (attempts === 1) {
					socket.write(
						`HTTP/1.1 200 OK\r\nContent-Length: ${payload.byteLength}\r\nConnection: close\r\n\r\n`,
					);
					socket.write(payload.subarray(0, 512), () => socket.end());
					return;
				}
				socket.write(
					`HTTP/1.1 200 OK\r\nContent-Length: ${payload.byteLength}\r\nConnection: close\r\n\r\n`,
				);
				socket.end(payload);
			});
		});
		await new Promise<void>((resolve) =>
			server.listen(0, "127.0.0.1", resolve),
		);
		const address = server.address();
		if (!address || typeof address === "string") {
			throw new Error("Expected TCP address");
		}
		const outDir = await mkdtemp(join(tmpdir(), "cap-fetch-rollback-"));
		let total = 0;
		try {
			const bytes = await downloadToFile(
				`http://127.0.0.1:${address.port}/seg.ts`,
				join(outDir, "seg.ts"),
				{
					fetchImpl: fetch,
					signal: new AbortController().signal,
					attempts: 2,
					requestTimeoutMs: 5_000,
					onBytes: (delta) => {
						total += delta;
					},
				},
			);
			expect(attempts).toBe(2);
			expect(bytes).toBe(payload.byteLength);
			expect(total).toBe(payload.byteLength);
		} finally {
			server.close();
			await rm(outDir, { recursive: true, force: true });
		}
	});

	test("falls back to FFmpeg when a master playlist references an extensionless child playlist", async () => {
		process.env.MEDIA_SERVER_STREAMING_HOSTS = "127.0.0.1";
		const server = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			fetch(request) {
				const url = new URL(request.url);
				if (url.pathname === "/master.m3u8") {
					const master = [
						"#EXTM3U",
						"#EXT-X-VERSION:3",
						"#EXT-X-STREAM-INF:BANDWIDTH=200000,RESOLUTION=64x64",
						`${server.url}video/playlist?id=123`,
					].join("\n");
					return new Response(master);
				}
				if (url.pathname === "/video/playlist") {
					return Bun.file(join(fixtureDir, "index.m3u8"))
						.text()
						.then(
							(content) =>
								new Response(
									content.replace(/^(segment\d+\.ts)$/gm, `${server.url}$1`),
								),
						);
				}
				const name = url.pathname.slice(1);
				if (/^segment\d+\.ts$/.test(name)) {
					return new Response(Bun.file(join(fixtureDir, name)));
				}
				return new Response(null, { status: 404 });
			},
		});

		try {
			const handle = await downloadVideoToTemp(
				`${server.url}master.m3u8`,
				".m3u8",
			);
			try {
				const directMkv = join(fixtureDir, "direct-extless.mkv");
				execFileSync("ffmpeg", [
					"-v",
					"error",
					"-y",
					"-i",
					join(fixtureDir, "index.m3u8"),
					"-map",
					"0",
					"-c",
					"copy",
					directMkv,
				]);
				expect(streamHash(handle.path)).toBe(streamHash(directMkv));
			} finally {
				await handle.cleanup();
			}
		} finally {
			server.stop(true);
		}
	});

	test("cancels queued Semaphore waits immediately on abort without leaking slots", async () => {
		const semaphore = new Semaphore(1);
		const hold = Promise.withResolvers<void>();
		const first = semaphore.run(() => hold.promise);
		const controller = new AbortController();
		const reason = new Error("cancelled");
		const queued = semaphore.run(
			async () => "should not run",
			false,
			controller.signal,
		);
		controller.abort(reason);
		await expect(queued).rejects.toBe(reason);
		hold.resolve();
		await first;
		await expect(semaphore.run(async () => "ok")).resolves.toBe("ok");
	});
});
