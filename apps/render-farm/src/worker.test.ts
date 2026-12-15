import { describe, expect, test } from "bun:test";
import { randomUUID } from "node:crypto";
import {
	existsSync,
	mkdirSync as fsMkdirSync,
	rmSync as fsRmSync,
	mkdtempSync,
	readFileSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import * as fmp4 from "./fmp4";
import * as hls from "./hls";
import {
	type AudioTask,
	MIN_PART,
	type TranscodeTask,
	type VideoTask,
	type WorkItem,
} from "./protocol";
import * as renderCache from "./render-cache";
import * as stitch from "./stitch";
import * as transcode from "./transcode";

function harness(
	options: {
		presignGate?: Promise<void>;
		probeStalls?: boolean;
		stashFails?: boolean;
		workDir?: string;
		remoteObjects?: Map<string, Uint8Array>;
		env?: Record<string, string>;
	} = {},
) {
	const spawned: string[] = [];
	const killed: string[] = [];
	const removed: string[] = [];
	const intervals: (() => void)[] = [];
	const remoteObjects = options.remoteObjects ?? new Map<string, Uint8Array>();
	const fetched: { url: string; body?: Uint8Array }[] = [];
	let uploads = 0;
	let materializeCalls = 0;
	const projectRoot = options.workDir
		? join(options.workDir, "job")
		: "/work/job";
	const source = readFileSync(
		new URL("./worker.ts", import.meta.url),
		"utf8",
	).replace(/^import[\s\S]*?from "[^"]+";\n/gm, "");
	const deps = {
		randomUUID,
		join,
		...fmp4,
		...hls,
		...renderCache,
		...transcode,
		processCpuSeconds: async () => 0,
		sampleThreads: async () => ({}),
		availableParallelism: () => 1,
		hostname: () => "worker-test",
		mkdirSync: (path: string, opts?: { recursive?: boolean }) => {
			try {
				fsMkdirSync(path, opts);
			} catch {}
		},
		rmSync: (path: string) => {
			removed.push(path);
			try {
				fsRmSync(path, { force: true });
			} catch {}
		},
		mediaS3ConfigFromEnv: () => ({}),
		s3ConfigFromEnv: () => ({}),
		...stitch,
		MIN_PART,
		ProjectCache: class {
			root = projectRoot;
			async materialize() {
				materializeCalls++;
				return { bytes: 0, ms: 0, requests: 0 };
			}
			close() {}
		},
		S3: class {
			async presignFresh() {
				await options.presignGate;
				return "https://media.test/source";
			}
			async uploadFile() {
				uploads++;
				return 42;
			}
			async head(key: string) {
				const value = remoteObjects.get(key);
				return value ? { size: value.byteLength } : null;
			}
			async get(key: string) {
				const value = remoteObjects.get(key);
				if (!value) throw new Error(`missing ${key}`);
				return value.slice();
			}
			async list(prefix = "") {
				return [...remoteObjects.keys()]
					.filter((key) => key.startsWith(prefix))
					.map((key) => ({ key, modifiedAt: Date.now() }));
			}
			async delete(key: string) {
				remoteObjects.delete(key);
			}
			put(key: string, body: Uint8Array | string) {
				if (options.stashFails)
					return Promise.reject(new Error("stash upload failed"));
				remoteObjects.set(
					key,
					typeof body === "string"
						? new TextEncoder().encode(body)
						: body.slice(),
				);
				return Promise.resolve();
			}
			async uploadPart() {
				return "etag";
			}
		},
		fetch: async (url: string, init?: RequestInit) => {
			const body = init?.body;
			fetched.push({
				url: String(url),
				body: (body instanceof Uint8Array
					? body.slice()
					: body instanceof ArrayBuffer
						? new Uint8Array(body.slice(0))
						: undefined) as Uint8Array | undefined,
			});
			return new Response("ok");
		},
		process: {
			env: {
				RF_SLOTS: "0",
				RF_AUDIO_SLOTS: "0",
				RF_CACHE: "0",
				RF_WORK_DIR: options.workDir ?? "/tmp/rf-worker",
				...options.env,
			},
			on: () => {},
		},
		setInterval: (callback: () => void) => intervals.push(callback),
		console: { log() {}, warn() {}, error() {} },
		Bun: {
			file: (path: string) => {
				const load = () => new Uint8Array(readFileSync(path));
				return {
					slice(start = 0, end?: number) {
						return {
							arrayBuffer: async () => {
								const data = load();
								const from = Math.max(0, start);
								const to = Math.min(data.byteLength, end ?? data.byteLength);
								return data.slice(from, to).buffer;
							},
						};
					},
					arrayBuffer: async () => load().buffer,
				};
			},
			spawn: (args: string[]) => {
				const [command] = args;
				const name = command ?? "";
				spawned.push(name);
				if (name === "ffmpeg") {
					const output = args[args.length - 1];
					if (output) {
						try {
							writeFileSync(output, new Uint8Array(8).fill(3));
						} catch {}
					}
				}
				const exit = Promise.withResolvers<number>();
				let output: ReadableStreamDefaultController<Uint8Array>;
				let exitCode: number | null = null;
				const stdout = new ReadableStream<Uint8Array>({
					start(controller) {
						output = controller;
						if (name !== "ffprobe" || options.probeStalls === false) {
							controller.close();
							exitCode = 0;
							exit.resolve(0);
						}
					},
				});
				return {
					stdout,
					stderr: new Response("").body,
					exited: exit.promise,
					get exitCode() {
						return exitCode;
					},
					kill(signal: string) {
						killed.push(`${name}:${signal}`);
						if (exitCode === null) {
							exitCode = 137;
							output.close();
							exit.resolve(exitCode);
						}
					},
				};
			},
		},
	};
	const compiled = new Bun.Transpiler({ loader: "ts" }).transformSync(source);
	const worker = new Function(
		...Object.keys(deps),
		`${compiled}\nreturn {runVideo, runAudio, runTranscode, cancel, busy, progress, transcoders, engineEnv, uploadLayout};`,
	)(...Object.values(deps)) as {
		runVideo: (
			task: VideoTask,
			engine: {
				pid: number;
				onEvent: ((event: Record<string, unknown>) => void) | null;
				onProgress: ((frames: number) => void) | null;
				request: (
					op: string,
					body: Record<string, unknown>,
				) => Promise<unknown>;
			},
			queuedMs: number,
		) => Promise<unknown>;
		runAudio: (
			task: AudioTask,
			engine: {
				pid: number;
				request: (
					op: string,
					body: Record<string, unknown>,
				) => Promise<unknown>;
				kill: () => void;
			},
			queuedMs: number,
		) => Promise<unknown>;
		runTranscode: (task: TranscodeTask, slot: number) => Promise<number>;
		cancel: (taskIds: string[]) => void;
		busy: Map<number, WorkItem>;
		progress: Map<number, { lastProgressAt: number }>;
		transcoders: Map<number, unknown>;
		engineEnv: (
			env: Record<string, string | undefined>,
		) => Record<string, string>;
		uploadLayout: (
			task: unknown,
			segments: { bytes: Uint8Array }[],
			bytes: number,
		) => Promise<unknown>;
	};
	return {
		...worker,
		spawned,
		killed,
		removed,
		intervals,
		fetched,
		remoteObjects,
		uploads: () => uploads,
		materializeCalls: () => materializeCalls,
	};
}

const task: TranscodeTask = {
	kind: "transcode",
	taskId: "tc:test",
	source: "source.webm",
	output: "source.mp4",
	keyframeSeconds: 1,
};

describe("transcode cancellation", () => {
	test("cancelling a stalled probe kills it and prevents the encoder from starting", async () => {
		const h = harness();
		h.busy.set(0, task);
		const pending = h.runTranscode(task, 0);
		for (let i = 0; i < 20; i++) await Promise.resolve();
		expect(h.spawned).toEqual(["ffprobe"]);
		h.cancel([task.taskId]);
		await expect(pending).rejects.toThrow("transcode cancelled");
		expect(h.killed).toEqual(["ffprobe:SIGKILL"]);
		expect(h.spawned).toEqual(["ffprobe"]);
		expect(h.transcoders.size).toBe(0);
		expect(h.progress.size).toBe(0);
		expect(h.removed).toHaveLength(1);
		expect(h.uploads()).toBe(0);
	});

	test("the watchdog releases a stalled probe without waiting for cancellation", async () => {
		const h = harness();
		const pending = h.runTranscode(task, 0);
		for (let i = 0; i < 20; i++) await Promise.resolve();
		const progress = h.progress.get(0);
		if (!progress) throw new Error("missing progress");
		progress.lastProgressAt = 0;
		h.intervals[0]?.();
		await expect(pending).rejects.toThrow("transcode cancelled");
		expect(h.killed).toEqual(["ffprobe:SIGKILL"]);
		expect(h.spawned).toEqual(["ffprobe"]);
		expect(h.transcoders.size).toBe(0);
	});

	test("cancellation while obtaining credentials prevents a later probe", async () => {
		const gate = Promise.withResolvers<void>();
		const h = harness({ presignGate: gate.promise });
		h.busy.set(0, task);
		const pending = h.runTranscode(task, 0);
		h.cancel([task.taskId]);
		gate.resolve();
		await expect(pending).rejects.toThrow("transcode cancelled");
		expect(h.spawned).toEqual([]);
		expect(h.transcoders.size).toBe(0);
	});

	test("an uncancelled source still encodes, uploads and releases its process", async () => {
		const h = harness({ probeStalls: false });
		expect(await h.runTranscode(task, 0)).toBe(42);
		expect(h.spawned).toEqual(["ffprobe", "ffmpeg"]);
		expect(h.killed).toEqual([]);
		expect(h.uploads()).toBe(1);
		expect(h.transcoders.size).toBe(0);
		expect(h.progress.size).toBe(0);
	});
});

describe("engine environment", () => {
	test("keeps decoder readahead off unless the deployment sets it", () => {
		const h = harness();
		expect(h.engineEnv({}).CAP_DECODER_READAHEAD).toBe("0");
		expect(
			h.engineEnv({ CAP_DECODER_READAHEAD: "4" }).CAP_DECODER_READAHEAD,
		).toBe("4");
	});
});

describe("chunk upload", () => {
	const upload = {
		key: "out/job.mp4",
		uploadId: "upload",
		firstPart: 2,
		partLimit: 3,
		partTarget: MIN_PART,
		stashKey: "stash/job/0",
	};
	const chunk = new Uint8Array(1024);

	test("a stash that failed before the final wait fails the chunk", async () => {
		const worker = harness({ stashFails: true });
		await expect(
			worker.uploadLayout({ upload }, [{ bytes: chunk }], chunk.byteLength),
		).rejects.toThrow("stash upload failed");
	});

	test("a stored stash reports the chunk's bytes", async () => {
		const worker = harness();
		expect(
			await worker.uploadLayout(
				{ upload },
				[{ bytes: chunk }],
				chunk.byteLength,
			),
		).toEqual({
			parts: [],
			stash: { key: "stash/job/0", bytes: chunk.byteLength },
		});
	});
});

test("a failed video render removes its temporary output", async () => {
	const worker = harness();
	const task: VideoTask = {
		kind: "video",
		taskId: "job:v0",
		jobId: "job",
		chunk: 0,
		fps: 30,
		resolution: [1920, 1080],
		bpp: 0.1,
		frames: [0, 30],
		threads: 1,
		files: [],
		upload: {
			key: "out/job.mp4",
			uploadId: "upload",
			firstPart: 2,
			partLimit: 3,
			partTarget: MIN_PART,
			stashKey: "stash/job/0",
		},
		audio: null,
		hls: null,
	};
	const engine = {
		pid: 1,
		onEvent: null,
		onProgress: null,
		request: () => Promise.reject(new Error("render failed")),
	};
	await expect(worker.runVideo(task, engine, 0)).rejects.toThrow(
		"render failed",
	);
	expect(worker.removed).toHaveLength(1);
	expect(worker.removed[0]).toStartWith("/work/job/v0-");
	expect(worker.removed[0]).toEndWith(".h264");
});

function cachedVideoTask(): VideoTask {
	const task: VideoTask = {
		kind: "video",
		taskId: "job:v0",
		jobId: "job",
		chunk: 0,
		fps: 30,
		resolution: [1920, 1080],
		bpp: 0.3,
		frames: [0, 2],
		threads: 8,
		files: [],
		upload: {
			key: "out/job.mp4",
			uploadId: "upload",
			firstPart: 2,
			partLimit: 10,
			partTarget: MIN_PART,
			stashKey: "stash/job/c0",
		},
		audio: null,
		hls: null,
	};
	task.cacheKey = renderCache.videoTaskCacheKey(task, {
		RF_CACHE_TOOL_VERSION: "tool",
		RF_ENCODER: "libx264",
	});
	return task;
}

function fakeVideoEngine(
	sizes: number[],
	calls: string[],
	events = false,
): {
	pid: number;
	onEvent: ((event: Record<string, unknown>) => void) | null;
	onProgress: ((frames: number) => void) | null;
	request: (op: string, body: Record<string, unknown>) => Promise<unknown>;
} {
	const engine = {
		pid: 1,
		onEvent: null as ((event: Record<string, unknown>) => void) | null,
		onProgress: null as ((frames: number) => void) | null,
		request: async (op: string, body: Record<string, unknown>) => {
			calls.push(op);
			writeFileSync(
				body.out as string,
				Buffer.concat(sizes.map((size) => Buffer.alloc(size, 1))),
			);
			if (events) engine.onEvent?.({ extradata: "AAAA" });
			return {
				width: 64,
				height: 36,
				sizes,
				keyframes: [0],
				extradata: "AAAA",
				bytes: sizes.reduce((sum, size) => sum + size, 0),
				timings: { render_ms: 1 },
			};
		},
	};
	return engine;
}

const cacheEnv = {
	RF_CACHE: "1",
	RF_CACHE_TOOL_VERSION: "tool",
	RF_ENCODER: "libx264",
	RF_TRANSCODE_ENCODER: "libx264",
};

describe("worker chunk cache", () => {
	test("video reruns hit the local cache without materializing or calling the engine, and corruption rebuilds", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-worker-cache-"));
		const cacheDir = join(workDir, "cache");
		const h = harness({
			workDir,
			env: { ...cacheEnv, RF_CACHE_DIR: cacheDir },
		});
		const task = cachedVideoTask();
		const calls: string[] = [];
		const first = (await h.runVideo(
			task,
			fakeVideoEngine([5, 5], calls),
			0,
		)) as {
			sizes: number[];
			keyframes: number[];
			extradata: string;
			videoRuns: unknown[];
			audioRuns: unknown[];
			bytes: number;
			parts: unknown[];
			stash: unknown;
			cache?: { hit: boolean; source: string };
		};
		expect(calls).toEqual(["video"]);
		expect(first.cache).toMatchObject({ hit: false, source: "render" });
		expect(h.materializeCalls()).toBe(1);
		const second = (await h.runVideo(
			task,
			fakeVideoEngine([5, 5], [], false),
			0,
		)) as typeof first;
		expect(calls).toEqual(["video"]);
		expect(second.cache).toMatchObject({ hit: true, source: "local" });
		expect(h.materializeCalls()).toBe(1);
		expect(second.sizes).toEqual(first.sizes);
		expect(second.keyframes).toEqual(first.keyframes);
		expect(second.videoRuns).toEqual(first.videoRuns);
		expect(second.audioRuns).toEqual(first.audioRuns);
		expect(second.bytes).toBe(first.bytes);
		expect(second.parts).toEqual(first.parts);
		expect(second.stash).toEqual(first.stash);

		const payloadPath = join(
			cacheDir,
			"v1",
			"video",
			task.cacheKey ?? "",
			"payload.h264",
		);
		expect(existsSync(payloadPath)).toBe(true);
		writeFileSync(payloadPath, new Uint8Array(3));
		const rebuildCalls: string[] = [];
		const rebuilt = (await h.runVideo(
			task,
			fakeVideoEngine([5, 5], rebuildCalls),
			0,
		)) as typeof first;
		expect(rebuildCalls).toEqual(["video"]);
		expect(rebuilt.cache).toMatchObject({ hit: false, source: "render" });
		const third = (await h.runVideo(
			task,
			fakeVideoEngine([5, 5], []),
			0,
		)) as typeof first;
		expect(third.cache).toMatchObject({ hit: true, source: "local" });
		fsRmSync(workDir, { recursive: true, force: true });
	});

	test("video reruns on another worker reuse the remote cache and populate local disk", async () => {
		const root = mkdtempSync(join(tmpdir(), "cap-worker-remote-"));
		const remote = new Map<string, Uint8Array>();
		const firstWork = join(root, "w1");
		const secondWork = join(root, "w2");
		const firstCache = join(root, "c1");
		const secondCache = join(root, "c2");
		const first = harness({
			workDir: firstWork,
			remoteObjects: remote,
			env: {
				...cacheEnv,
				RF_CACHE_DIR: firstCache,
				RF_CACHE_REMOTE: "1",
			},
		});
		const task = cachedVideoTask();
		const calls: string[] = [];
		const fresh = (await first.runVideo(
			task,
			fakeVideoEngine([5, 5], calls),
			0,
		)) as { cache?: { hit: boolean; source: string } };
		expect(fresh.cache).toMatchObject({ hit: false, source: "render" });
		expect(remote.has(`cache/v1/video/${task.cacheKey}/payload.h264`)).toBe(
			true,
		);
		expect(remote.has(`cache/v1/video/${task.cacheKey}/meta.json`)).toBe(true);

		const second = harness({
			workDir: secondWork,
			remoteObjects: remote,
			env: {
				...cacheEnv,
				RF_CACHE_DIR: secondCache,
				RF_CACHE_REMOTE: "1",
			},
		});
		const remoteCalls: string[] = [];
		const reused = (await second.runVideo(
			task,
			fakeVideoEngine([5, 5], remoteCalls),
			0,
		)) as { cache?: { hit: boolean; source: string }; bytes: number };
		expect(remoteCalls).toEqual([]);
		expect(reused.cache).toMatchObject({ hit: true, source: "remote" });
		expect(reused.bytes).toBe(10);
		expect(
			existsSync(
				join(secondCache, "v1", "video", task.cacheKey ?? "", "payload.h264"),
			),
		).toBe(true);
		fsRmSync(root, { recursive: true, force: true });
	});

	test("HLS segments from a cached hit match a fresh render byte for byte", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-worker-hls-"));
		const h = harness({
			workDir,
			env: { ...cacheEnv, RF_CACHE_DIR: join(workDir, "cache") },
		});
		const task = {
			...cachedVideoTask(),
			hls: { prefix: "hls/job", segmentFrames: 60 },
		};
		const fresh = (await h.runVideo(
			task,
			fakeVideoEngine([5, 5], [], true),
			0,
		)) as { cache?: { hit: boolean } };
		expect(fresh.cache?.hit).toBe(false);
		const segmentKey = "hls/job/c0-p2-0.m4s";
		const freshSegment = h.remoteObjects.get(segmentKey);
		expect(freshSegment).toBeDefined();
		const freshReport = h.fetched.find((entry) =>
			entry.url.includes("/segment"),
		);
		expect(freshReport).toBeDefined();
		const hit = (await h.runVideo(
			task,
			fakeVideoEngine([5, 5], [], false),
			0,
		)) as { cache?: { hit: boolean } };
		expect(hit.cache?.hit).toBe(true);
		const hitSegment = h.remoteObjects.get(segmentKey);
		expect(hitSegment).toEqual(freshSegment);
		const reports = h.fetched.filter((entry) => entry.url.includes("/segment"));
		expect(reports).toHaveLength(2);
		expect(new TextDecoder().decode(reports[1]?.body)).toBe(
			new TextDecoder().decode(freshReport?.body),
		);
		fsRmSync(workDir, { recursive: true, force: true });
	});

	test("audio reruns reuse the cached AAC packets", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-worker-audio-"));
		const h = harness({
			workDir,
			env: { ...cacheEnv, RF_CACHE_DIR: join(workDir, "cache") },
		});
		const task: AudioTask = {
			kind: "audio",
			taskId: "job:a0",
			jobId: "job",
			section: 0,
			fps: 30,
			range: [0, 48_000],
			preroll: 0,
			files: [],
		};
		task.cacheKey = renderCache.audioTaskCacheKey(task, {
			RF_CACHE_TOOL_VERSION: "tool",
		});
		const packets = Uint8Array.from([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
		const engineCalls: string[] = [];
		const audioEngine = {
			pid: 1,
			request: async (op: string, body: Record<string, unknown>) => {
				engineCalls.push(op);
				writeFileSync(body.out as string, packets);
				return {
					first_packet: 0,
					sizes: [4, 6],
					extradata: "ASC",
					timings: { render_ms: 1 },
				};
			},
			kill: () => {},
		};
		await h.runAudio(task, audioEngine, 0);
		await h.runAudio(
			task,
			{
				pid: 1,
				request: async () => {
					throw new Error("engine should not run");
				},
				kill: () => {},
			},
			0,
		);
		expect(engineCalls).toEqual(["audio"]);
		const decode = (body: Uint8Array | undefined) => {
			if (!body) throw new Error("missing audio body");
			const view = new DataView(body.buffer, body.byteOffset);
			const length = view.getUint32(0);
			const meta = JSON.parse(
				new TextDecoder().decode(body.subarray(4, 4 + length)),
			) as { cache?: { hit: boolean }; sizes: number[]; extradata: string };
			return { meta, data: body.subarray(4 + length) };
		};
		const firstBody = decode(h.fetched[0]?.body);
		const hitBody = decode(h.fetched[1]?.body);
		expect(firstBody.meta.cache?.hit).toBe(false);
		expect(hitBody.meta.cache?.hit).toBe(true);
		expect(hitBody.meta.sizes).toEqual(firstBody.meta.sizes);
		expect(hitBody.meta.sizes).toEqual([4, 6]);
		expect(hitBody.meta.extradata).toBe("ASC");
		expect(hitBody.data).toEqual(firstBody.data);
		expect(hitBody.data).toEqual(Buffer.from(packets));
		fsRmSync(workDir, { recursive: true, force: true });
	});

	test("transcode reruns reuse the cached MP4 without spawning ffmpeg", async () => {
		const workDir = mkdtempSync(join(tmpdir(), "cap-worker-transcode-"));
		const h = harness({
			workDir,
			probeStalls: false,
			env: { ...cacheEnv, RF_CACHE_DIR: join(workDir, "cache") },
		});
		const task: TranscodeTask = {
			kind: "transcode",
			taskId: "tc:test",
			source: "source.webm",
			output: "source.mp4",
			keyframeSeconds: 1,
		};
		task.cacheKey = renderCache.transcodeCacheKey(
			{
				source: task.source,
				keyframeSeconds: 1,
				toolVersion: "tool",
				encoder: "libx264",
			},
			{},
		);
		expect(await h.runTranscode(task, 0)).toBe(42);
		expect(h.spawned).toEqual(["ffprobe", "ffmpeg"]);
		expect(h.uploads()).toBe(1);
		expect(await h.runTranscode(task, 0)).toBe(42);
		expect(h.spawned).toEqual(["ffprobe", "ffmpeg"]);
		expect(h.uploads()).toBe(2);
		fsRmSync(workDir, { recursive: true, force: true });
	});
});
