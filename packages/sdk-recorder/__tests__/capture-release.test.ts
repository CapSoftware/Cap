import { afterEach, beforeEach, expect, spyOn, test } from "bun:test";
import { once } from "node:events";
import { createServer } from "node:http";
import { CapRecorder } from "../src/index";
import { MultipartClient } from "../src/upload/multipart-client";
import { createUpload, UPLOAD_TOKEN, UPLOADS_URL } from "./create-upload";

class Track {
	readyState: MediaStreamTrackState = "live";
	onended: (() => void) | null = null;
	constructor(readonly kind: "video" | "audio") {}
	stop() {
		this.readyState = "ended";
	}
}

class Stream {
	constructor(private readonly tracks: Track[]) {}
	getTracks() {
		return this.tracks;
	}
	getVideoTracks() {
		return this.tracks.filter((track) => track.kind === "video");
	}
	getAudioTracks() {
		return this.tracks.filter((track) => track.kind === "audio");
	}
}

class Encoder {
	static latest: Encoder;
	state: RecordingState = "inactive";
	stopGate: Promise<void> | null = null;
	ondataavailable: ((event: { data: Blob }) => void) | null = null;
	onstop: (() => void) | null = null;
	constructor() {
		Encoder.latest = this;
	}
	static isTypeSupported() {
		return true;
	}
	start() {
		this.state = "recording";
		this.ondataavailable?.({ data: new Blob(["recording bytes"]) });
	}
	pause() {
		this.state = "paused";
	}
	stop() {
		if (this.state === "inactive") return;
		this.state = "inactive";
		const finish = () => {
			this.ondataavailable?.({ data: new Blob(["final recording bytes"]) });
			this.onstop?.();
		};
		if (this.stopGate) this.stopGate.then(finish);
		else queueMicrotask(finish);
	}
}

const originals = ["navigator", "MediaStream", "MediaRecorder", "fetch"].map(
	(name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)] as const,
);

beforeEach(() => {
	for (const [name, value] of Object.entries({
		MediaStream: Stream,
		MediaRecorder: Encoder,
	})) {
		Object.defineProperty(globalThis, name, { configurable: true, value });
	}
});

afterEach(() => {
	for (const [name, descriptor] of originals) {
		if (descriptor) Object.defineProperty(globalThis, name, descriptor);
		else Reflect.deleteProperty(globalThis, name);
	}
});

test.each(["recording", "paused", "upload failure"] as const)(
	"releases capture before an upload settles from %s",
	async (scenario) => {
		const camera = new Track("video");
		const microphone = new Track("audio");
		const started = Promise.withResolvers<void>();
		const gate = Promise.withResolvers<void>();
		let uploaded = "";
		const globals = {
			navigator: {
				mediaDevices: {
					getUserMedia: async (constraints: MediaStreamConstraints) =>
						new Stream([constraints.video ? camera : microphone]),
				},
			},
			fetch: async (input: string, init?: RequestInit) => {
				if (input === UPLOADS_URL) {
					started.resolve();
					await gate.promise;
					if (scenario === "upload failure") {
						return new Response("Fixture unavailable", { status: 503 });
					}
					return Response.json({
						videoId: "fixture",
						shareUrl: "https://fixture.invalid/s/fixture",
						embedUrl: "https://fixture.invalid/embed/fixture",
					});
				}
				if (input.endsWith("/initiate")) {
					return Response.json({ uploadId: "upload" });
				}
				if (input.endsWith("/presign-part")) {
					return Response.json({
						parts: [
							{ partNumber: 1, presignedUrl: "https://fixture.invalid/part" },
						],
					});
				}
				if (input === "https://fixture.invalid/part") {
					uploaded = await new Response(init?.body).text();
					return new Response(null, { headers: { ETag: "fixture-etag" } });
				}
				if (input.endsWith("/complete")) {
					return Response.json({ success: true });
				}
				throw new Error(`Unexpected request ${input}`);
			},
		};
		for (const [name, value] of Object.entries(globals)) {
			Object.defineProperty(globalThis, name, { configurable: true, value });
		}
		const recorder = new CapRecorder({ createUpload, mode: "camera" });
		let stopping: ReturnType<CapRecorder["stop"]> | undefined;
		try {
			await recorder.start();
			if (scenario === "paused") recorder.pause();
			stopping = recorder.stop();
			await started.promise;
			expect(recorder.phase).toBe("uploading");
			expect(camera.readyState).toBe("ended");
			expect(microphone.readyState).toBe("ended");
			gate.resolve();
			if (scenario === "upload failure") {
				await expect(stopping).rejects.toThrow("Upload was not created (503)");
				expect(recorder.phase).toBe("error");
			} else {
				await expect(stopping).resolves.toMatchObject({ videoId: "fixture" });
				expect(uploaded).toBe("recording bytesfinal recording bytes");
				expect(recorder.phase).toBe("complete");
			}
		} finally {
			gate.resolve();
			await stopping?.catch(() => {});
			recorder.destroy();
		}
	},
);

test.each(["explicit replacement", "source-ended replacement", "destroy only"])(
	"destroy cancels a pending encoder stop: %s",
	async (scenario) => {
		const oldDisplay = new Track("video");
		const oldMicrophone = new Track("audio");
		const display = new Track("video");
		const microphone = new Track("audio");
		const gate = Promise.withResolvers<void>();
		const requests: string[] = [];
		const uploaded: string[] = [];
		const phases: string[] = [];
		const errors: Error[] = [];
		const completed: string[] = [];
		let displayRequests = 0;
		let microphoneRequests = 0;
		for (const [name, value] of Object.entries({
			navigator: {
				mediaDevices: {
					getDisplayMedia: async () =>
						new Stream([displayRequests++ === 0 ? oldDisplay : display]),
					getUserMedia: async () =>
						new Stream([
							microphoneRequests++ === 0 ? oldMicrophone : microphone,
						]),
				},
			},
			fetch: async (input: string, init?: RequestInit) => {
				requests.push(input);
				if (input === UPLOADS_URL) {
					return Response.json({
						videoId: "replacement",
						shareUrl: "https://fixture.invalid/s/replacement",
						embedUrl: "https://fixture.invalid/embed/replacement",
					});
				}
				if (input.endsWith("/initiate")) {
					return Response.json({ uploadId: "upload" });
				}
				if (input.endsWith("/presign-part")) {
					return Response.json({
						parts: [
							{ partNumber: 1, presignedUrl: "https://fixture.invalid/part" },
						],
					});
				}
				if (input === "https://fixture.invalid/part") {
					uploaded.push(await new Response(init?.body).text());
					return new Response(null, { headers: { ETag: "fixture-etag" } });
				}
				if (input.endsWith("/complete")) {
					return Response.json({ success: true });
				}
				throw new Error(`Unexpected request ${input}`);
			},
		})) {
			Object.defineProperty(globalThis, name, { configurable: true, value });
		}
		const recorder = new CapRecorder({
			createUpload,
			camera: { enabled: false },
		});
		recorder.on("phasechange", ({ phase }) => phases.push(phase));
		recorder.on("error", ({ error }) => errors.push(error));
		recorder.on("complete", ({ videoId }) => completed.push(videoId));
		let stopping: Promise<unknown> | undefined;
		try {
			await recorder.start();
			Encoder.latest.stopGate = gate.promise;
			if (scenario === "source-ended replacement") oldDisplay.onended?.();
			else stopping = recorder.stop().catch((error: unknown) => error);
			expect(recorder.phase).toBe("stopping");
			expect(requests).toEqual([]);
			recorder.destroy();
			expect(oldDisplay.readyState).toBe("ended");
			expect(oldMicrophone.readyState).toBe("ended");
			if (scenario !== "destroy only") await recorder.start();
			const phasesBeforeFinalData = [...phases];
			gate.resolve();
			await new Promise<void>((resolve) => setImmediate(resolve));
			if (scenario !== "destroy only") {
				expect(display.readyState).toBe("live");
				expect(microphone.readyState).toBe("live");
			}
			expect(recorder.phase).toBe(
				scenario === "destroy only" ? "idle" : "recording",
			);
			expect(phases).toEqual(phasesBeforeFinalData);
			expect(requests).toEqual([]);
			expect(errors).toEqual([]);
			expect(completed).toEqual([]);
			if (stopping) {
				expect(await stopping).toMatchObject({
					name: "AbortError",
					message: "Recording was canceled",
				});
			}
			if (scenario === "destroy only") return;
			oldDisplay.onended?.();
			await new Promise<void>((resolve) => setImmediate(resolve));
			expect(recorder.phase).toBe("recording");
			expect(requests).toEqual([]);
			stopping = recorder.stop();
			await expect(stopping).resolves.toMatchObject({ videoId: "replacement" });
			expect(uploaded).toEqual(["recording bytesfinal recording bytes"]);
			expect(completed).toEqual(["replacement"]);
			expect(errors).toEqual([]);
			expect(display.readyState).toBe("ended");
			expect(microphone.readyState).toBe("ended");
			expect(recorder.phase).toBe("complete");
		} finally {
			gate.resolve();
			await stopping?.catch(() => {});
			recorder.destroy();
			await new Promise<void>((resolve) => setImmediate(resolve));
		}
	},
);

test.each([
	["create", false],
	["create", true],
	["upload", false],
	["upload", true],
	["complete", false],
	["complete", true],
] as const)(
	"a stale %s response (reject: %s) cannot replace or clean up a restarted recording",
	async (stage, reject) => {
		const oldCamera = new Track("video");
		const camera = new Track("video");
		const gate = Promise.withResolvers<void>();
		const entered = Promise.withResolvers<void>();
		const phases: string[] = [];
		const errors: Error[] = [];
		const completed: string[] = [];
		let captures = 0;
		let creations = 0;
		const waitForOldResponse = async () => {
			entered.resolve();
			await gate.promise;
			if (reject) throw new TypeError("Fixture request failed");
		};
		for (const [name, value] of Object.entries({
			navigator: {
				mediaDevices: {
					getUserMedia: async () =>
						new Stream([captures++ === 0 ? oldCamera : camera]),
				},
			},
			fetch: async (input: string, init?: RequestInit) => {
				const body =
					init?.body && typeof init.body === "string"
						? JSON.parse(init.body)
						: {};
				if (input === UPLOADS_URL) {
					const videoId = creations++ === 0 ? "old" : "replacement";
					if (videoId === "old" && stage === "create")
						await waitForOldResponse();
					return Response.json({
						videoId,
						shareUrl: `https://fixture.invalid/s/${videoId}`,
						embedUrl: `https://fixture.invalid/embed/${videoId}`,
					});
				}
				if (input.endsWith("/initiate"))
					return Response.json({ uploadId: "upload" });
				if (input.endsWith("/presign-part"))
					return Response.json({
						parts: [
							{
								partNumber: 1,
								presignedUrl: `https://fixture.invalid/part/${body.videoId}`,
							},
						],
					});
				if (input.startsWith("https://fixture.invalid/part/")) {
					if (input.endsWith("/old") && stage === "upload")
						await waitForOldResponse();
					return new Response(null, { headers: { ETag: "fixture-etag" } });
				}
				if (input.endsWith("/complete")) {
					if (body.videoId === "old" && stage === "complete")
						await waitForOldResponse();
					return Response.json({ success: true });
				}
				if (input.endsWith("/abort")) return Response.json({ success: true });
				throw new Error(`Unexpected request ${input}`);
			},
		}))
			Object.defineProperty(globalThis, name, { configurable: true, value });
		const recorder = new CapRecorder({
			createUpload,
			mode: "camera",
			microphone: { enabled: false },
		});
		recorder.on("phasechange", ({ phase }) => phases.push(phase));
		recorder.on("error", ({ error }) => errors.push(error));
		recorder.on("complete", ({ videoId }) => completed.push(videoId));
		let oldStop: Promise<unknown> | undefined;
		try {
			await recorder.start();
			oldStop = recorder.stop().catch((error: unknown) => error);
			await entered.promise;
			recorder.destroy();
			await recorder.start();
			const phasesBeforeResponse = [...phases];
			const videoIdBeforeResponse = recorder.videoId;
			gate.resolve();
			expect(await oldStop).toMatchObject({ name: "AbortError" });
			expect(recorder.phase).toBe("recording");
			expect(recorder.videoId).toBe(videoIdBeforeResponse);
			expect(camera.readyState).toBe("live");
			expect(phases).toEqual(phasesBeforeResponse);
			expect(completed).toEqual([]);
			expect(errors).toEqual([]);
			await expect(recorder.stop()).resolves.toMatchObject({
				videoId: "replacement",
			});
			expect(completed).toEqual(["replacement"]);
			expect(camera.readyState).toBe("ended");
		} finally {
			gate.resolve();
			await oldStop;
			recorder.destroy();
		}
	},
);

test.each([
	{ event: "complete", destroyFirst: true },
	{ event: "error", destroyFirst: true },
	{ event: "complete", destroyFirst: false },
	{ event: "error", destroyFirst: false },
] as const)(
	"a restart from the $event callback (destroyFirst=$destroyFirst) retains its new capture",
	async ({ event, destroyFirst }) => {
		const cameras = [new Track("video"), new Track("video")];
		let captures = 0;
		Object.defineProperty(globalThis, "navigator", {
			configurable: true,
			value: {
				mediaDevices: {
					getUserMedia: async () => new Stream([cameras[captures++] as Track]),
				},
			},
		});
		const uploadBlob = spyOn(MultipartClient.prototype, "uploadBlob");
		if (event === "complete") uploadBlob.mockResolvedValue(undefined);
		else uploadBlob.mockRejectedValue(new Error("Fixture upload failed"));
		const recorder = new CapRecorder({
			createUpload: async () => ({
				videoId: "fixture",
				token: "cut_fixture-token",
				shareUrl: "https://fixture.invalid/s/fixture",
				embedUrl: "https://fixture.invalid/embed/fixture",
			}),
			mode: "camera",
			microphone: { enabled: false },
		});
		let restart: Promise<void> | undefined;
		recorder.on(event, () => {
			if (destroyFirst) recorder.destroy();
			restart = recorder.start();
		});
		try {
			await recorder.start();
			const stopped = await recorder.stop().catch((error: unknown) => error);
			if (event === "complete")
				expect(stopped).toMatchObject({ videoId: "fixture" });
			else expect(stopped).toBeInstanceOf(Error);
			expect(restart).toBeDefined();
			await restart;
			expect(recorder.phase).toBe("recording");
			expect(cameras[0]?.readyState).toBe("ended");
			expect(cameras[1]?.readyState).toBe("live");
		} finally {
			recorder.destroy();
			uploadBlob.mockRestore();
		}
	},
);

test("starts again after a failed upload without leaking the old capture", async () => {
	let failing = true;
	const tracks: Track[] = [];
	const successfulParts: string[] = [];
	let uploads = 0;
	let aborts = 0;
	Object.defineProperty(globalThis, "navigator", {
		configurable: true,
		value: {
			mediaDevices: {
				getDisplayMedia: async () => {
					const track = new Track("video");
					tracks.push(track);
					return new Stream([track]);
				},
			},
		},
	});
	const server = createServer(async (req, res) => {
		const chunks: Buffer[] = [];
		for await (const chunk of req) chunks.push(chunk);
		const body = Buffer.concat(chunks).toString();
		if (req.url === "/part") {
			if (failing) {
				res.writeHead(500).end();
				return;
			}
			successfulParts.push(body);
			res.writeHead(200, { ETag: "test-etag" }).end();
			return;
		}
		res.setHeader("Content-Type", "application/json");
		if (req.url?.endsWith("/upload/multipart/initiate")) {
			res.end(JSON.stringify({ uploadId: "test-upload" }));
		} else if (req.url?.endsWith("/upload/multipart/presign-part")) {
			res.end(
				JSON.stringify({
					parts: [{ partNumber: 1, presignedUrl: `${apiBase}/part` }],
				}),
			);
		} else if (req.url?.endsWith("/upload/multipart/abort")) {
			aborts += 1;
			res.end("{}");
		} else if (req.url?.endsWith("/upload/multipart/complete")) {
			res.end("{}");
		} else {
			res.writeHead(404).end();
		}
	});
	const listening = once(server, "listening");
	server.listen(0, "127.0.0.1");
	await listening;
	const address = server.address();
	if (!address || typeof address === "string")
		throw new Error("No upload port");
	const apiBase = `http://127.0.0.1:${address.port}`;
	const recorder = new CapRecorder({
		apiBase,
		createUpload: async () => ({
			videoId: `test-video-${++uploads}`,
			token: UPLOAD_TOKEN,
			shareUrl: `${apiBase}/share`,
			embedUrl: `${apiBase}/embed`,
		}),
		camera: { enabled: false },
		microphone: { enabled: false },
	});
	try {
		await recorder.start();
		await expect(recorder.stop()).rejects.toThrow("Failed to upload part 1");
		expect(recorder.phase).toBe("error");
		expect(tracks[0]?.readyState).toBe("ended");
		expect(aborts).toBe(1);

		failing = false;
		await recorder.start();
		expect(recorder.phase).toBe("recording");
		expect(tracks).toHaveLength(2);
		expect(tracks[1]?.readyState).toBe("live");

		const result = await recorder.stop();
		expect(result.videoId).toBe("test-video-2");
		expect(uploads).toBe(2);
		expect(tracks[1]?.readyState).toBe("ended");
		expect(successfulParts).toEqual(["recording bytesfinal recording bytes"]);
	} finally {
		recorder.destroy();
		server.close();
	}
});
