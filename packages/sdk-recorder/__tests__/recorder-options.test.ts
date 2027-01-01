import { afterEach, beforeEach, expect, jest, mock, test } from "bun:test";
import { CapRecorder } from "../src/index";
import type { RecorderPhase } from "../src/types";
import { createUpload, UPLOAD_TOKEN, UPLOADS_URL } from "./create-upload";

class Track {
	readonly kind = "video";
	readyState = "live";
	onended: (() => void) | null = null;
	stop() {
		this.readyState = "ended";
	}
}

class Stream {
	constructor(private tracks: Track[]) {}
	getTracks() {
		return this.tracks;
	}
	getVideoTracks() {
		return this.tracks;
	}
	getAudioTracks() {
		return [];
	}
}

class Encoder {
	static latest: Encoder;
	stopGate: Promise<void> | null = null;
	constructor() {
		Encoder.latest = this;
	}
	state = "inactive";
	ondataavailable: ((event: { data: Blob }) => void) | null = null;
	onstop: (() => void) | null = null;
	static isTypeSupported() {
		return true;
	}
	start() {
		this.state = "recording";
	}
	pause() {
		this.state = "paused";
	}
	resume() {
		this.state = "recording";
	}
	stop() {
		if (this.state === "inactive") return;
		this.state = "inactive";
		if (!this.onstop) return;
		this.ondataavailable?.({ data: new Blob(["recording"]) });
		if (this.stopGate) this.stopGate.then(this.onstop);
		else queueMicrotask(this.onstop);
	}
}

const originals = new Map(
	[
		"navigator",
		"MediaStream",
		"MediaRecorder",
		"setTimeout",
		"clearTimeout",
		"fetch",
		"performance",
	].map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]),
);

let displayTracks: Track[];
let denyDisplay: boolean;

beforeEach(() => {
	displayTracks = [];
	denyDisplay = false;
	const globals = {
		navigator: {
			mediaDevices: {
				getUserMedia: async () => new Stream([new Track()]),
				getDisplayMedia: async () => {
					if (denyDisplay)
						throw new DOMException("Permission denied", "NotAllowedError");
					const track = new Track();
					displayTracks.push(track);
					return new Stream([track]);
				},
			},
		},
		MediaStream: Stream,
		MediaRecorder: Encoder,
	};
	for (const [key, value] of Object.entries(globals)) {
		Object.defineProperty(globalThis, key, { configurable: true, value });
	}
});

function setTestClock(now: () => number) {
	Object.defineProperty(globalThis, "performance", {
		configurable: true,
		value: { now },
	});
}

test.each(["recording", "paused"] as const)(
	"uploads the duration at stop when %s",
	async (phase) => {
		let now = 0;
		const durations: number[] = [];
		setTestClock(() => now);
		Object.defineProperty(globalThis, "fetch", {
			configurable: true,
			value: async (input: string, init?: RequestInit) => {
				if (input === UPLOADS_URL) {
					now = 5000;
					return Response.json({
						videoId: "test-video",
						shareUrl: "https://cap.so/s/test-video",
						embedUrl: "https://cap.so/embed/test-video",
					});
				}
				if (input.endsWith("/initiate"))
					return Response.json({ uploadId: "test-upload" });
				if (input.endsWith("/presign-part"))
					return Response.json({
						parts: [
							{ partNumber: 1, presignedUrl: "https://upload.invalid/part" },
						],
					});
				if (input === "https://upload.invalid/part")
					return new Response(null, { headers: { ETag: "test-etag" } });
				if (input.endsWith("/complete")) {
					const body = JSON.parse(String(init?.body));
					durations.push(body.durationInSecs);
					return Response.json({ success: true });
				}
				throw new Error(`Unexpected request: ${input}`);
			},
		});
		const recorder = new CapRecorder({
			createUpload,
			mode: "camera",
			microphone: { enabled: false },
		});
		try {
			await recorder.start();
			now = 1500;
			if (phase === "paused") recorder.pause();
			now = 2000;
			await recorder.stop();
			expect(recorder.durationMs).toBe(phase === "paused" ? 1500 : 2000);
			expect(durations).toEqual([phase === "paused" ? 1.5 : 2]);
		} finally {
			recorder.destroy();
		}
	},
);

afterEach(() => {
	for (const [key, descriptor] of originals) {
		if (descriptor) Object.defineProperty(globalThis, key, descriptor);
		else Reflect.deleteProperty(globalThis, key);
	}
});

test.each([
	{ constructorLimit: undefined, startLimit: undefined, expected: 14_400_000 },
	{ constructorLimit: 1500, startLimit: undefined, expected: 1500 },
	{ constructorLimit: 1500, startLimit: 700, expected: 700 },
	{ constructorLimit: 1500, startLimit: 0, expected: 0 },
])("schedules $expected ms for the recording", async (scenario) => {
	const schedule = mock((_callback: () => void, _delay?: number) => 1);
	const globals = {
		setTimeout: schedule,
		clearTimeout: mock(() => {}),
	};
	for (const [key, value] of Object.entries(globals)) {
		Object.defineProperty(globalThis, key, { configurable: true, value });
	}
	const recorder = new CapRecorder({
		createUpload,
		mode: "camera",
		microphone: { enabled: false },
		maxDurationMs: scenario.constructorLimit,
	});
	try {
		await recorder.start({ maxDurationMs: scenario.startLimit });
		expect(recorder.phase).toBe("recording");
		expect(schedule.mock.calls).toEqual([
			[expect.any(Function), scenario.expected],
		]);
	} finally {
		recorder.destroy();
	}
});

function serveUploads() {
	let uploads = 0;
	let failPart = false;
	const uploadedBytes: number[] = [];
	const requests: string[] = [];
	const credentials: (string | undefined)[] = [];
	const fetch = mock(async (input: string, init?: RequestInit) => {
		requests.push(input);
		credentials.push(
			(init?.headers as Record<string, string> | undefined)?.Authorization,
		);
		if (input === UPLOADS_URL)
			return Response.json({
				videoId: `test-video-${++uploads}`,
				s3Key: "test-key",
				shareUrl: "https://cap.so/s/test-video",
				embedUrl: "https://cap.so/embed/test-video",
			});
		if (input.endsWith("/initiate"))
			return Response.json({ uploadId: "test-upload" });
		if (input.endsWith("/presign-part"))
			return Response.json({
				parts: [{ partNumber: 1, presignedUrl: "https://upload.invalid/part" }],
			});
		if (input === "https://upload.invalid/part") {
			if (failPart) return new Response(null, { status: 500 });
			uploadedBytes.push((init?.body as Blob).size);
			return new Response(null, { headers: { ETag: "test-etag" } });
		}
		if (input.endsWith("/abort")) return Response.json({ success: true });
		if (input.endsWith("/complete")) return Response.json({ success: true });
		throw new Error(`Unexpected request: ${input}`);
	});
	Object.defineProperty(globalThis, "fetch", {
		configurable: true,
		value: fetch,
	});
	return {
		requests,
		credentials,
		uploadedBytes,
		setFailPart(value: boolean) {
			failPart = value;
		},
	};
}

test("leaves paused time out of the recording limit", async () => {
	jest.useFakeTimers();
	serveUploads();
	const recorder = createRecorder();
	try {
		const completed = new Promise((resolve) =>
			recorder.on("complete", resolve),
		);
		await recorder.start({ maxDurationMs: 3000 });
		jest.advanceTimersByTime(1000);
		recorder.pause();
		jest.advanceTimersByTime(8000);
		expect(recorder.phase).toBe("paused");
		recorder.resume();
		jest.advanceTimersByTime(1999);
		expect(recorder.phase).toBe("recording");
		jest.advanceTimersByTime(1);
		await completed;
		expect(recorder.durationMs).toBe(3000);
	} finally {
		recorder.destroy();
		jest.useRealTimers();
	}
});

test.each([-60_000, 60_000])(
	"keeps the active limit when the clock shifts by %i ms",
	async (shift) => {
		jest.useFakeTimers();
		serveUploads();
		const recorder = createRecorder();
		try {
			const completed = new Promise((resolve) =>
				recorder.on("complete", resolve),
			);
			await recorder.start({ maxDurationMs: 3000 });
			jest.advanceTimersByTime(1000);
			jest.setSystemTime(Date.now() + shift);
			recorder.pause();
			expect(recorder.durationMs).toBe(1000);
			jest.advanceTimersByTime(4000);
			recorder.resume();
			jest.advanceTimersByTime(1999);
			expect(recorder.phase).toBe("recording");
			jest.advanceTimersByTime(1);
			expect(recorder.phase).not.toBe("recording");
			await completed;
			expect(recorder.durationMs).toBe(3000);
		} finally {
			recorder.destroy();
			jest.useRealTimers();
		}
	},
);

test("the limit still finishes a recording whose source ends during a pause", async () => {
	jest.useFakeTimers();
	const { uploadedBytes } = serveUploads();
	const recorder = createRecorder();
	try {
		const completed = new Promise((resolve) =>
			recorder.on("complete", resolve),
		);
		await recorder.start({ maxDurationMs: 3000 });
		jest.advanceTimersByTime(1000);
		recorder.pause();
		Encoder.latest.stop();
		await Promise.resolve();
		jest.advanceTimersByTime(1999);
		expect(recorder.phase).toBe("paused");
		jest.advanceTimersByTime(1);
		await completed;
		expect(recorder.durationMs).toBe(1000);
		expect(uploadedBytes).toEqual(["recording".length]);
	} finally {
		recorder.destroy();
		jest.useRealTimers();
	}
});

test("a replaced recording that stops late leaves the new limit alone", async () => {
	jest.useFakeTimers();
	serveUploads();
	const recorder = createRecorder();
	const gate = Promise.withResolvers<void>();
	try {
		await recorder.start({ maxDurationMs: 3000 });
		Encoder.latest.stopGate = gate.promise;
		recorder.destroy();
		await recorder.start({ maxDurationMs: 3000 });
		jest.advanceTimersByTime(1000);
		recorder.pause();
		gate.resolve();
		await gate.promise;
		jest.advanceTimersByTime(8000);
		expect(recorder.phase).toBe("paused");
	} finally {
		recorder.destroy();
		jest.useRealTimers();
	}
});

test.each([0, 100])(
	"finishes a recording paused at its limit of %i ms",
	async (maxDurationMs) => {
		jest.useFakeTimers();
		serveUploads();
		const recorder = createRecorder();
		try {
			const completed = new Promise((resolve) =>
				recorder.on("complete", resolve),
			);
			let now = 0;
			setTestClock(() => now);
			await recorder.start({ maxDurationMs });
			now = maxDurationMs;
			recorder.pause();
			expect(recorder.phase).toBe("paused");
			jest.advanceTimersByTime(0);
			await completed;
			expect(recorder.durationMs).toBe(maxDurationMs);
		} finally {
			recorder.destroy();
			jest.useRealTimers();
		}
	},
);

test("reports the duration of a recording that lasts one tick", async () => {
	jest.useFakeTimers();
	serveUploads();
	const recorder = createRecorder();
	const durations: number[] = [];
	recorder.on("durationchange", ({ durationMs }) => durations.push(durationMs));
	try {
		const completed = new Promise((resolve) =>
			recorder.on("complete", resolve),
		);
		await recorder.start({ maxDurationMs: 100 });
		jest.advanceTimersByTime(100);
		await completed;
		expect(durations).toEqual([100]);
	} finally {
		recorder.destroy();
		jest.useRealTimers();
	}
});

test.each([
	{ options: {}, expectedBase: "https://cap.so" },
	{
		options: { apiBase: undefined, mode: undefined },
		expectedBase: "https://cap.so",
	},
	{
		options: { apiBase: "https://custom.invalid" },
		expectedBase: "https://custom.invalid",
	},
	{ options: { apiBase: "" }, expectedBase: "" },
])("uploads to '$expectedBase' with options $options", async (scenario) => {
	const { requests, credentials } = serveUploads();
	const recorder = new CapRecorder({
		createUpload,
		microphone: { enabled: false },
		...scenario.options,
	});
	try {
		await recorder.start();
		await recorder.stop();
		expect(recorder.phase).toBe("complete");
		const base = `${scenario.expectedBase}/api/developer/sdk/v1`;
		expect(requests).toEqual([
			UPLOADS_URL,
			`${base}/upload/multipart/initiate`,
			`${base}/upload/multipart/presign-part`,
			"https://upload.invalid/part",
			`${base}/upload/multipart/complete`,
		]);
		const bearer = `Bearer ${UPLOAD_TOKEN}`;
		expect(credentials).toEqual([undefined, bearer, bearer, undefined, bearer]);
	} finally {
		recorder.destroy();
	}
});

test.each([
	{ paused: false, pendingStop: false },
	{ paused: true, pendingStop: false },
	{ paused: false, pendingStop: true },
	{ paused: true, pendingStop: true },
])(
	"saves an ended source with paused=$paused and pendingStop=$pendingStop",
	async ({ paused, pendingStop }) => {
		const requests: string[] = [];
		let uploaded = "";
		const fetch = mock(async (input: string, init?: RequestInit) => {
			requests.push(input);
			if (input === UPLOADS_URL)
				return Response.json({
					videoId: "test-video",
					s3Key: "test-key",
					shareUrl: "https://cap.so/s/test-video",
					embedUrl: "https://cap.so/embed/test-video",
				});
			if (input.endsWith("/initiate"))
				return Response.json({ uploadId: "test-upload" });
			if (input.endsWith("/presign-part"))
				return Response.json({
					parts: [
						{ partNumber: 1, presignedUrl: "https://upload.invalid/part" },
					],
				});
			if (input === "https://upload.invalid/part") {
				uploaded = await new Response(init?.body).text();
				return new Response(null, { headers: { ETag: "test-etag" } });
			}
			if (input.endsWith("/complete")) return Response.json({ success: true });
			throw new Error(`Unexpected request: ${input}`);
		});
		Object.defineProperty(globalThis, "fetch", {
			configurable: true,
			value: fetch,
		});
		const recorder = new CapRecorder({
			createUpload,
			mode: "camera",
			microphone: { enabled: false },
		});
		try {
			await recorder.start();
			if (paused) recorder.pause();
			const encoder = Encoder.latest;
			encoder.ondataavailable?.({ data: new Blob(["recording"]) });
			encoder.state = "inactive";
			if (!pendingStop) encoder.onstop?.();
			let settled = false;
			const stopping = recorder.stop().then((result) => {
				settled = true;
				return result;
			});
			await new Promise<void>((resolve) => setImmediate(resolve));
			expect(settled).toBe(!pendingStop);
			if (pendingStop) {
				expect(requests).toEqual([]);
				encoder.ondataavailable?.({ data: new Blob(["final"]) });
				encoder.onstop?.();
			}
			expect(await stopping).toEqual({
				videoId: "test-video",
				shareUrl: "https://cap.so/s/test-video",
				embedUrl: "https://cap.so/embed/test-video",
			});
			expect(recorder.phase).toBe("complete");
			expect(requests).toContain("https://upload.invalid/part");
			expect(uploaded).toBe(pendingStop ? "recordingfinal" : "recording");
		} finally {
			recorder.destroy();
		}
	},
);

function createRecorder() {
	return new CapRecorder({
		createUpload,
		camera: { enabled: false },
		microphone: { enabled: false },
	});
}

test("starts again after capture permission is denied", async () => {
	denyDisplay = true;
	serveUploads();
	const phases: RecorderPhase[] = [];
	const recorder = createRecorder();
	recorder.on("phasechange", ({ phase }) => phases.push(phase));
	try {
		await expect(recorder.start()).rejects.toThrow();
		expect(recorder.phase).toBe("error");

		denyDisplay = false;
		await recorder.start();
		expect(recorder.phase).toBe("recording");

		const result = await recorder.stop();
		expect(result.videoId).toBe("test-video-1");
		expect(phases).toEqual([
			"requesting-permission",
			"error",
			"requesting-permission",
			"recording",
			"stopping",
			"uploading",
			"complete",
		]);
	} finally {
		recorder.destroy();
	}
});

test("starts again after a failed upload without leaking the old capture", async () => {
	const calls = serveUploads();
	calls.setFailPart(true);

	const recorder = createRecorder();
	try {
		await recorder.start();
		await expect(recorder.stop()).rejects.toThrow();
		expect(recorder.phase).toBe("error");
		expect(displayTracks[0]?.readyState).toBe("ended");
		expect(calls.requests.filter((url) => url.endsWith("/abort"))).toHaveLength(
			1,
		);

		calls.setFailPart(false);
		await recorder.start();
		expect(recorder.phase).toBe("recording");
		expect(displayTracks).toHaveLength(2);
		expect(displayTracks[1]?.readyState).toBe("live");

		const result = await recorder.stop();
		expect(result.videoId).toBe("test-video-2");
		expect(calls.requests.filter((url) => url === UPLOADS_URL)).toHaveLength(2);
		expect(calls.uploadedBytes).toEqual([9]);
	} finally {
		recorder.destroy();
	}
});

test.each(["complete", "error"] as const)(
	"restarting from the %s callback without destroy keeps recording",
	async (event) => {
		const calls = serveUploads();
		calls.setFailPart(event === "error");
		const recorder = createRecorder();
		let restart: Promise<void> | undefined;
		recorder.on(event, () => {
			if (restart) return;
			calls.setFailPart(false);
			restart = recorder.start();
		});
		try {
			await recorder.start();
			if (event === "error") {
				await expect(recorder.stop()).rejects.toThrow(
					"Failed to upload part 1",
				);
			} else {
				await recorder.stop();
			}
			expect(restart).toBeDefined();
			await restart;
			expect(recorder.phase).toBe("recording");
			expect(displayTracks).toHaveLength(2);

			const second = await recorder.stop();
			expect(second.videoId).toBe("test-video-2");
			expect(calls.requests.filter((url) => url === UPLOADS_URL)).toHaveLength(
				2,
			);
		} finally {
			recorder.destroy();
		}
	},
);

test.each(["complete", "error"] as const)(
	"finishes notifying listeners before restarting from the %s phase",
	async (event) => {
		const calls = serveUploads();
		calls.setFailPart(event === "error");
		const recorder = createRecorder();
		let restart: Promise<void> | undefined;
		const events: string[] = [];
		try {
			await recorder.start();
			recorder.on("phasechange", ({ phase }) => {
				if (phase === event) restart = recorder.start();
			});
			recorder.on("phasechange", ({ phase }) => events.push(phase));
			recorder.on(event, () => events.push(event + ":" + recorder.videoId));
			if (event === "error")
				await expect(recorder.stop()).rejects.toThrow(
					"Failed to upload part 1",
				);
			else await recorder.stop();
			expect(restart).toBeDefined();
			await restart;
			expect(events).toEqual([
				"stopping",
				"uploading",
				event,
				event + ":test-video-1",
				"requesting-permission",
				"recording",
			]);
			expect(recorder.videoId).toBeNull();
		} finally {
			recorder.destroy();
		}
	},
);

test("starts again after a completed recording with fresh state", async () => {
	const calls = serveUploads();
	const recorder = createRecorder();
	try {
		await recorder.start();
		const first = await recorder.stop();
		expect(first.videoId).toBe("test-video-1");
		expect(recorder.phase).toBe("complete");
		expect(displayTracks[0]?.readyState).toBe("ended");

		await recorder.start();
		expect(recorder.phase).toBe("recording");
		expect(recorder.videoId).toBeNull();
		expect(recorder.durationMs).toBe(0);
		expect(displayTracks).toHaveLength(2);
		expect(displayTracks[1]?.readyState).toBe("live");

		const second = await recorder.stop();
		expect(second.videoId).toBe("test-video-2");
		expect(calls.requests.filter((url) => url === UPLOADS_URL)).toHaveLength(2);
	} finally {
		recorder.destroy();
	}
});

test("the restart owns startup before a listener can start again", async () => {
	const recorder = createRecorder();
	try {
		denyDisplay = true;
		await expect(recorder.start()).rejects.toThrow();
		denyDisplay = false;
		let nested: Promise<void> | undefined;
		recorder.on("phasechange", ({ phase }) => {
			if (phase === "idle" || phase === "requesting-permission")
				nested ??= recorder.start();
		});
		await recorder.start();
		await expect(nested).rejects.toThrow(
			'Cannot start from phase "requesting-permission"',
		);
		expect(displayTracks).toHaveLength(1);
	} finally {
		recorder.destroy();
	}
});

test.each(["phasechange", "durationchange"] as const)(
	"destroy during %s cancels restart before opening capture",
	async (event) => {
		const recorder = createRecorder();
		serveUploads();
		try {
			let now = 1000;
			setTestClock(() => now);
			await recorder.start();
			now = 2600;
			await recorder.stop();
			expect(recorder.durationMs).toBe(1600);
			const resets: number[] = [];
			recorder.on("phasechange", ({ phase }) => {
				if (event === "phasechange" && phase === "requesting-permission")
					recorder.destroy();
			});
			recorder.on("durationchange", ({ durationMs }) => {
				resets.push(durationMs);
				if (event === "durationchange") recorder.destroy();
			});
			await recorder.start();
			expect(recorder.phase).toBe("idle");
			expect(displayTracks).toHaveLength(1);
			expect(resets).toEqual([0]);
		} finally {
			recorder.destroy();
		}
	},
);

test("resets a nonzero duration once even when the new permission request fails", async () => {
	const recorder = createRecorder();
	serveUploads();
	try {
		let now = 1000;
		setTestClock(() => now);
		await recorder.start();
		now = 3000;
		await recorder.stop();
		const durations: number[] = [];
		recorder.on("durationchange", ({ durationMs }) =>
			durations.push(durationMs),
		);
		denyDisplay = true;
		await expect(recorder.start()).rejects.toThrow();
		expect(recorder.videoId).toBeNull();
		expect(recorder.durationMs).toBe(0);
		expect(durations).toEqual([0]);
		denyDisplay = false;
		await recorder.start();
		expect(durations).toEqual([0]);
	} finally {
		recorder.destroy();
	}
});
