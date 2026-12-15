import { describe, expect, test } from "bun:test";
import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import http from "node:http";
import { join } from "node:path";
import { ANNEX_B_PARAMETER_SETS } from "./boxes.test-util";
import { avcC, buildHeader } from "./mp4";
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
		presignUrl?: string;
		probeStalls?: boolean;
		probeOutput?: string;
		stashFails?: boolean;
	} = {},
) {
	const spawned: string[] = [];
	const spawnedArgs: string[][] = [];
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
			async materialize() {
				return { bytes: 0, ms: 0, requests: 0 };
			}
			close() {}
		},
		S3: class {
			async presignFresh() {
				await options.presignGate;
				return options.presignUrl ?? "https://media.test/source";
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
		process: {
			env: { RF_SLOTS: "0", RF_AUDIO_SLOTS: "0" },
			on: () => {},
		},
		setInterval: (callback: () => void) => intervals.push(callback),
		console: { log() {}, warn() {}, error() {} },
		Bun: {
			spawn: (args: string[]) => {
				const name = args[0] ?? "";
				spawned.push(name);
				spawnedArgs.push(args);
				const exit = Promise.withResolvers<number>();
				let output: ReadableStreamDefaultController<Uint8Array>;
				let exitCode: number | null = null;
				const stdout = new ReadableStream<Uint8Array>({
					start(controller) {
						output = controller;
						if (name !== "ffprobe" || options.probeStalls === false) {
							if (name === "ffprobe" && options.probeOutput) {
								controller.enqueue(
									new TextEncoder().encode(options.probeOutput),
								);
							}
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
		`${compiled}\nreturn {runVideo, runTranscode, cancel, busy, progress, transcoders, engineEnv, uploadLayout};`,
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
		spawnedArgs,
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

	test("header-eligible MP4 decides remux from moov without a second ffprobe scan", async () => {
		const sizes = new Uint32Array(150).fill(1024);
		const payloadSize = sizes.reduce((sum, size) => sum + size, 0);
		const header = buildHeader({
			width: 640,
			height: 360,
			fps: 30,
			video: {
				sizes,
				runs: [{ first: 0, count: 150, offset: 0 }],
				keyframes: Uint32Array.from([0, 60, 120]),
				avcC: avcC(ANNEX_B_PARAMETER_SETS),
			},
			audio: null,
			payloadSize,
			minimumSize: 0,
		});
		const file = new Uint8Array(header.byteLength + payloadSize);
		file.set(header, 0);

		const server = http.createServer((req, res) => {
			const match = req.headers.range?.match(/^bytes=(\d+)-(\d+)$/);
			const start = Number(match?.[1] ?? 0);
			const end = Math.min(
				Number(match?.[2] ?? file.byteLength - 1),
				file.byteLength - 1,
			);
			const slice = file.subarray(start, end + 1);
			res.writeHead(206, {
				"content-range": `bytes ${start}-${end}/${file.byteLength}`,
				"content-length": slice.byteLength,
			});
			res.end(slice);
		});
		await new Promise<void>((resolve) =>
			server.listen(0, "127.0.0.1", resolve),
		);
		const { port } = server.address() as { port: number };
		try {
			const h = harness({
				probeStalls: false,
				presignUrl: `http://127.0.0.1:${port}/video.mp4`,
				probeOutput:
					"codec_name=h264|width=640|height=360|has_b_frames=0|pix_fmt=yuv420p\n",
			});
			expect(await h.runTranscode(task, 0)).toBe(42);
			expect(h.spawned).toEqual(["ffprobe", "ffmpeg"]);
			expect(h.spawnedArgs[1]).toContain("copy");
		} finally {
			server.closeAllConnections();
			await new Promise<void>((resolve) => server.close(() => resolve()));
		}
	});

	test("cancelling during moov fetch aborts without starting fallback ffprobe or ffmpeg", async () => {
		const requestSeen = Promise.withResolvers<void>();
		const release = Promise.withResolvers<void>();
		const server = http.createServer((_req, res) => {
			requestSeen.resolve();
			void release.promise.then(() => {
				if (!res.destroyed) res.end();
			});
		});
		await new Promise<void>((resolve) =>
			server.listen(0, "127.0.0.1", resolve),
		);
		const { port } = server.address() as { port: number };
		try {
			const h = harness({
				probeStalls: false,
				presignUrl: `http://127.0.0.1:${port}/stall.mp4`,
				probeOutput:
					"codec_name=h264|width=640|height=360|has_b_frames=0|pix_fmt=yuv420p\n",
			});
			h.busy.set(0, task);
			const pending = h.runTranscode(task, 0);
			await requestSeen.promise;
			h.cancel([task.taskId]);
			await expect(pending).rejects.toThrow("transcode cancelled");
			expect(h.spawned).toEqual(["ffprobe"]);
			expect(h.uploads()).toBe(0);
		} finally {
			release.resolve();
			server.closeAllConnections();
			await new Promise<void>((resolve) => server.close(() => resolve()));
		}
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
