import { afterEach, describe, expect, spyOn, test } from "bun:test";

import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import app from "../../app";
import { extractAudioStream } from "../../lib/media-audio";
import { MediaDownloads } from "../../lib/media-downloads";
import { withMediaTransfers } from "../../lib/media-transfer";
import { generateThumbnail } from "../../lib/media-video";
import { verifyRecording } from "../../lib/recording-verification";
import { ensureTempDir, getTempDir } from "../../lib/temp-files";

const previousSecret = process.env.MEDIA_SERVER_WEBHOOK_SECRET;
const servers: ReturnType<typeof Bun.serve>[] = [];

afterEach(() => {
	for (const server of servers.splice(0)) server.stop(true);
	if (previousSecret === undefined)
		delete process.env.MEDIA_SERVER_WEBHOOK_SECRET;
	else process.env.MEDIA_SERVER_WEBHOOK_SECRET = previousSecret;
});

function startServer(
	fetch: (request: Request) => Response | Promise<Response>,
) {
	const server = Bun.serve({ port: 0, fetch });
	servers.push(server);
	return server;
}

describe("media request budgets", () => {
	test("bounds unstated content lengths as bytes arrive", async () => {
		const server = startServer(
			() =>
				new Response(
					new ReadableStream({
						start(controller) {
							controller.enqueue(new Uint8Array(2048));
							controller.close();
						},
					}),
				),
		);
		await expect(
			new MediaDownloads(undefined, undefined, 1024).run((downloads) =>
				downloads.text(server.url.href),
			),
		).rejects.toThrow("download byte limit");
	});
	test("bounds ordinary audio staging with the transfer budget and removes partial files", async () => {
		await ensureTempDir();
		const before = await readdir(getTempDir());
		let stagedPath = "";
		const cancelled = Promise.withResolvers<void>();
		const server = startServer(async () => {
			stagedPath =
				(await readdir(getTempDir())).find(
					(name) => name.startsWith("audio-input-") && !before.includes(name),
				) ?? "";
			return new Response(
				new ReadableStream({
					start(controller) {
						controller.enqueue(new Uint8Array(2048));
					},
					cancel() {
						cancelled.resolve();
					},
				}),
			);
		});
		const run = () =>
			extractAudioStream(new URL("audio.mp4", server.url).toString(), {
				timeoutMs: 1000,
			});
		await expect(withMediaTransfers(1024, run)).rejects.toThrow(
			"transfer budget",
		);
		expect(stagedPath).not.toBe("");
		expect(await readdir(getTempDir())).not.toContain(stagedPath);
		await cancelled.promise;
	});

	test("applies the thumbnail deadline while downloading", async () => {
		const timer = spyOn(AbortSignal, "timeout");
		const controller = new AbortController();
		const requested = Promise.withResolvers<void>();
		const server = startServer(() => {
			requested.resolve();
			return new Response(
				new ReadableStream({
					start(controller) {
						controller.enqueue(new Uint8Array([1]));
					},
				}),
			);
		});
		try {
			const thumbnail = generateThumbnail(
				new URL("video.mp4", server.url).toString(),
				5,
				{},
				controller.signal,
			);
			await requested.promise;
			controller.abort(new Error("download cancelled"));
			await expect(thumbnail).rejects.toThrow("download cancelled");
			expect(timer).toHaveBeenCalledWith(60_000);
		} finally {
			timer.mockRestore();
		}
	});

	test("returns JSON URL_NOT_ALLOWED before an audio stream response is sent", async () => {
		process.env.MEDIA_SERVER_WEBHOOK_SECRET = "test-secret";

		let requested = false;
		const server = startServer(() => {
			requested = true;
			return new Response(null, {
				status: 307,
				headers: { location: "http://169.254.169.254/private" },
			});
		});

		const response = await app.fetch(
			new Request("http://localhost/audio/convert", {
				method: "POST",
				headers: {
					"Content-Type": "application/json",
					"x-media-server-secret": "test-secret",
				},
				body: JSON.stringify({
					audioUrl: new URL("audio.mp4", server.url).toString(),
				}),
			}),
		);
		expect(requested).toBe(true);
		expect(response.status).toBe(400);
		expect(await response.json()).toMatchObject({ code: "URL_NOT_ALLOWED" });
	});

	test("accounts for remote verification staging in the managed temp directory and removes it on timeout", async () => {
		await ensureTempDir();
		const before = await readdir(getTempDir());
		let managedPath = "";
		const server = startServer(async () => {
			managedPath =
				(await readdir(getTempDir())).find(
					(name) => name.startsWith("recording-") && !before.includes(name),
				) ?? "";
			return new Response(
				new ReadableStream({
					start(controller) {
						controller.enqueue(new Uint8Array([1]));
					},
				}),
			);
		});
		await expect(
			verifyRecording(new URL("recording.mp4", server.url).toString(), {
				allowObservedDuration: true,
				requireAudio: false,
				timeoutMs: 100,
			}),
		).rejects.toThrow("timed out");
		expect(managedPath).not.toBe("");
		expect(await readdir(getTempDir())).not.toContain(managedPath);
	});

	test("shares the recording deadline between staging and decode", async () => {
		const budget = 4000;
		let servingMs = 0;
		const server = startServer(async () => {
			const start = performance.now();
			const bytes = await readFile(
				join(import.meta.dir, "../fixtures/test-with-audio.mp4"),
			);
			servingMs = performance.now() - start;
			return new Response(bytes);
		});
		const timers = spyOn(globalThis, "setTimeout");
		try {
			await verifyRecording(new URL("recording.mp4", server.url).toString(), {
				allowObservedDuration: true,
				requireAudio: false,
				hasAudio: true,
				timeoutMs: budget,
			});
			const deadlines = timers.mock.calls
				.map(([, delay]) => delay)
				.filter((delay) => delay !== undefined && delay > 0 && delay <= budget);
			expect(deadlines).toHaveLength(2);
			expect(deadlines[0]).toBe(budget);
			expect(servingMs).toBeGreaterThan(0);
			expect(deadlines[1]).toBeLessThanOrEqual(budget - servingMs);
		} finally {
			timers.mockRestore();
		}
	});

	test("enforces the transfer budget on non-internal recording URLs", async () => {
		const bytes = await readFile(
			join(import.meta.dir, "../fixtures/test-with-audio.mp4"),
		);
		const server = startServer(() => new Response(bytes));
		await expect(
			withMediaTransfers(1024, () =>
				verifyRecording(new URL("recording.mp4", server.url).toString(), {
					allowObservedDuration: true,
					requireAudio: false,
				}),
			),
		).rejects.toThrow("transfer budget");
	});
});
