import { describe, expect, test } from "bun:test";
import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
	MIN_PART,
	type TranscodeTask,
	type VideoTask,
	type WorkItem,
} from "./protocol";
import * as stitch from "./stitch";
import * as transcode from "./transcode";

function harness(
	options: {
		presignGate?: Promise<void>;
		probeStalls?: boolean;
		stashFails?: boolean;
		coordinator?: string;
		download?: (paths: string[]) => void;
		render?: (frames: [number, number], nearEnd: () => void) => Promise<void>;
	} = {},
) {
	const spawned: string[] = [];
	const killed: string[] = [];
	const removed: string[] = [];
	const intervals: (() => void)[] = [];
	let uploads = 0;
	const source = readFileSync(
		new URL("./worker.ts", import.meta.url),
		"utf8",
	).replace(/^import[\s\S]*?from "[^"]+";\n/gm, "");
	const deps = {
		randomUUID,
		join,
		...transcode,
		processCpuSeconds: async () => 0,
		sampleThreads: async () => ({}),
		availableParallelism: () => 1,
		hostname: () => "worker-test",
		mkdirSync: () => {},
		rmSync: (path: string) => removed.push(path),
		mediaS3ConfigFromEnv: () => ({}),
		s3ConfigFromEnv: () => ({}),
		...stitch,
		MIN_PART,
		ProjectCache: class {
			root = "/work/job";
			async materialize(files: { path: string }[]) {
				options.download?.(files.map((file) => file.path));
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
			put() {
				return options.stashFails
					? Promise.reject(new Error("stash upload failed"))
					: Promise.resolve();
			}
			async uploadPart() {
				return "etag";
			}
		},
		Engine: class {
			pid = 1;
			alive = true;
			onEvent = null;
			onProgress: ((frames: number) => void) | null = null;
			async request(kind: string, params: { frames: [number, number] }) {
				if (kind !== "video") return {};
				await options.render?.(params.frames, () =>
					this.onProgress?.(params.frames[1] - params.frames[0]),
				);
				return {
					width: 2,
					height: 2,
					sizes: [16],
					keyframes: [0],
					extradata: "",
					bytes: 16,
					timings: {},
				};
			}
			kill() {}
		},
		process: {
			env: {
				RF_SLOTS: options.coordinator ? "1" : "0",
				RF_AUDIO_SLOTS: "0",
				RF_COORDINATOR_URL: options.coordinator,
			},
			on: () => {},
		},
		setInterval: (callback: () => void) => intervals.push(callback),
		console: { log() {}, warn() {}, error() {} },
		Bun: {
			sleep: () => new Promise<void>(() => {}),
			file: () => new Blob([new Uint8Array(16)]),
			spawn: ([command]: string[]) => {
				const name = command ?? "";
				spawned.push(name);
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
		`${compiled}\nreturn {runVideo, runTranscode, cancel, busy, progress, transcoders, engineEnv, uploadLayout, prefetches};`,
	)(...Object.values(deps)) as {
		runVideo: (
			task: VideoTask,
			engine: {
				pid: number;
				onEvent: ((event: Record<string, unknown>) => void) | null;
				onProgress: ((frames: number) => void) | null;
				request: () => Promise<never>;
			},
			queuedMs: number,
		) => Promise<unknown>;
		runTranscode: (task: TranscodeTask, slot: number) => Promise<number>;
		cancel: (taskIds: string[]) => void;
		prefetches: Map<number, { cancelled: Set<string> }>;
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
		uploads: () => uploads,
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

describe("cancelling a prefetched chunk", () => {
	const chunk = (index: number): VideoTask => ({
		kind: "video",
		taskId: `job:v${index}`,
		jobId: "job",
		chunk: index,
		fps: 30,
		resolution: [1920, 1080],
		bpp: 0.1,
		frames: [index * 30, (index + 1) * 30],
		threads: 1,
		files: [
			{
				path: `source-${index}`,
				key: `source-${index}`,
				size: 1,
				ranges: "all",
			},
		],
		upload: {
			key: "out/job.mp4",
			uploadId: "upload",
			firstPart: 2,
			partLimit: 3,
			partTarget: MIN_PART,
			stashKey: `stash/job/${index}`,
		},
		audio: null,
		hls: null,
	});

	async function run(cancelWhen: "reserved" | "in flight") {
		const rendered: number[] = [];
		const downloaded: string[] = [];
		const reported: string[] = [];
		const secondReserved = Promise.withResolvers<void>();
		const firstRender = Promise.withResolvers<() => void>();
		const finishFirst = Promise.withResolvers<void>();
		const prefetchAsked = Promise.withResolvers<void>();
		const answerPrefetch = Promise.withResolvers<void>();
		const thirdStarted = Promise.withResolvers<void>();
		const queue = [chunk(0), chunk(1), chunk(2)];
		const server = Bun.serve({
			port: 0,
			async fetch(request) {
				const { pathname } = new URL(request.url);
				if (pathname === "/work") {
					const { prefetch } = (await request.json()) as { prefetch: boolean };
					const task = queue.shift();
					if (!task) return new Promise<Response>(() => {});
					if (prefetch && task.chunk === 1) {
						prefetchAsked.resolve();
						await answerPrefetch.promise;
					}
					return Response.json({ task, finished: [] });
				}
				reported.push(decodeURIComponent(pathname));
				return Response.json({});
			},
		});
		try {
			const worker = harness({
				coordinator: server.url.href,
				download: (paths) => {
					downloaded.push(...paths);
					if (paths.includes("source-1")) secondReserved.resolve();
				},
				render: async ([start], nearEnd) => {
					rendered.push(start / 30);
					if (start === 60) thirdStarted.resolve();
					if (start !== 0) return;
					firstRender.resolve(nearEnd);
					await finishFirst.promise;
				},
			});
			(await firstRender.promise)();
			await prefetchAsked.promise;
			if (cancelWhen === "reserved") {
				answerPrefetch.resolve();
				await secondReserved.promise;
			}
			worker.cancel(["job:v1", "other:v0"]);
			worker.cancel([]);
			const recorded = [...(worker.prefetches.get(0)?.cancelled ?? [])];
			answerPrefetch.resolve();
			finishFirst.resolve();
			await thirdStarted.promise;
			return { rendered, downloaded, reported, recorded };
		} finally {
			server.stop(true);
		}
	}

	test("skips a chunk cancelled after it was reserved", async () => {
		expect(await run("reserved")).toEqual({
			rendered: [0, 2],
			downloaded: ["source-0", "source-1", "source-2"],
			reported: ["/tasks/job:v0/done"],
			recorded: ["job:v1"],
		});
	});

	test("skips a chunk cancelled while its prefetch was in flight", async () => {
		expect(await run("in flight")).toEqual({
			rendered: [0, 2],
			downloaded: ["source-0", "source-2"],
			reported: ["/tasks/job:v0/done"],
			recorded: ["job:v1", "other:v0"],
		});
	});
});
