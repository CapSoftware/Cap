import { describe, expect, test } from "bun:test";
import { randomUUID } from "node:crypto";
import {
	chmodSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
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
		heartbeat?: string;
		environment?: string;
	} = {},
) {
	const spawned: string[] = [];
	const killed: string[] = [];
	const removed: string[] = [];
	const intervals: (() => void)[] = [];
	const delays: number[] = [];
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
		process: {
			env: {
				RF_SLOTS: "0",
				RF_AUDIO_SLOTS: "0",
				RF_HEARTBEAT_MS: options.heartbeat,
				NODE_ENV: options.environment,
			},
			on: () => {},
		},
		setInterval: (callback: () => void, delay: number) => {
			delays.push(delay);
			return intervals.push(callback);
		},
		console: { log() {}, warn() {}, error() {} },
		Bun: {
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
		killed,
		removed,
		intervals,
		delays,
		uploads: () => uploads,
	};
}

test("only tests can shorten the three-second worker heartbeat", () => {
	for (const heartbeat of [undefined, "12000", "0", "-1", "0.5", "invalid"]) {
		expect(harness({ heartbeat, environment: "test" }).delays.at(-1)).toBe(
			3_000,
		);
	}
	expect(harness({ heartbeat: "40", environment: "test" }).delays.at(-1)).toBe(
		40,
	);
	for (const heartbeat of ["1", "40", "12000"]) {
		expect(
			harness({ heartbeat, environment: "production" }).delays.at(-1),
		).toBe(3_000);
	}
});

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

describe("prefetched task cancellation", () => {
	const workerEntry = fileURLToPath(new URL("./worker.ts", import.meta.url));
	const makeVideoTask = (chunk: number): VideoTask => ({
		kind: "video",
		taskId: `job:v${chunk}`,
		jobId: "job",
		chunk,
		fps: 30,
		resolution: [1920, 1080],
		bpp: 0.1,
		frames: [chunk * 30, (chunk + 1) * 30],
		threads: 1,
		files: [
			{
				path: `chunk-${chunk}.bin`,
				key: `src/chunk-${chunk}.bin`,
				size: 1,
				ranges: "all",
			},
		],
		upload: {
			key: "out/job.mp4",
			uploadId: "upload",
			firstPart: 2 + chunk * 4,
			partLimit: 3,
			partTarget: MIN_PART,
			stashKey: `stash/job/${chunk}`,
		},
		audio: null,
		hls: null,
	});

	const writeTestEngine = (dir: string) => {
		const scriptPath = join(dir, "engine.ts");
		const binPath = join(dir, "engine");
		writeFileSync(
			scriptPath,
			[
				'const gateUrl = process.env.TEST_ENGINE_GATE_URL ?? "";',
				"const decoder = new TextDecoder();",
				'let buffer = "";',
				"for await (const chunk of Bun.stdin.stream()) {",
				"	buffer += decoder.decode(chunk, { stream: true });",
				'	let nl = buffer.indexOf("\\n");',
				"	while (nl >= 0) {",
				"		const line = buffer.slice(0, nl);",
				"		buffer = buffer.slice(nl + 1);",
				'		nl = buffer.indexOf("\\n");',
				"		if (!line.trim()) continue;",
				"		const req = JSON.parse(line);",
				'		if (req.op === "warm") {',
				'			process.stdout.write(JSON.stringify({ id: req.id, ok: true, result: {} }) + "\\n");',
				"			continue;",
				"		}",
				'		if (req.op === "video") {',
				'			process.stdout.write(JSON.stringify({ progress: 30 }) + "\\n");',
				"			await fetch(gateUrl, {",
				'				method: "POST",',
				'				headers: { "content-type": "application/json" },',
				"				body: JSON.stringify({ frames: req.frames }),",
				"			});",
				"			await Bun.write(req.out, new Uint8Array([1]));",
				"			process.stdout.write(",
				"				JSON.stringify({",
				"					id: req.id,",
				"					ok: true,",
				"					result: {",
				"						width: 1920,",
				"						height: 1080,",
				"						sizes: [1],",
				"						keyframes: [0],",
				'						extradata: "",',
				"						bytes: 1,",
				"						timings: {},",
				"					},",
				'				}) + "\\n",',
				"			);",
				"		}",
				"	}",
				"}",
			].join("\n"),
		);
		writeFileSync(
			binPath,
			`#!/bin/sh\nexec "${process.execPath}" --no-env-file run "${scriptPath}"\n`,
		);
		chmodSync(binPath, 0o755);
		return binPath;
	};

	const spawnRealWorker = (
		origin: string,
		workDir: string,
		engineBin: string,
	) => {
		const baseEnv = Object.fromEntries(
			Object.entries(process.env).filter(([key]) => !key.startsWith("RF_")),
		);
		return Bun.spawn([process.execPath, "--no-env-file", "run", workerEntry], {
			stdout: "pipe",
			stderr: "pipe",
			env: {
				...baseEnv,
				RF_COORDINATOR_URL: origin,
				RF_ENGINE_BIN: engineBin,
				RF_WORK_DIR: workDir,
				RF_SLOTS: "1",
				RF_AUDIO_SLOTS: "0",
				RF_HEARTBEAT_MS: "40",
				NODE_ENV: "test",
				RF_PREFETCH_LEAD_MS: "2500",
				RF_S3_ENDPOINT: origin,
				RF_S3_BUCKET: "test",
				RF_S3_ACCESS_KEY_ID: "test",
				RF_S3_SECRET_ACCESS_KEY: "test",
				RF_S3_URL_STYLE: "path",
				TEST_ENGINE_GATE_URL: `${origin}/engine-gate`,
			},
		});
	};

	test("drops a prefetched task cancelled after /work delivers it", async () => {
		const firstTask = makeVideoTask(0);
		const prefetchedTask = makeVideoTask(1);
		const tempDir = mkdtempSync(join(tmpdir(), "rf-worker-prefetch-"));
		const workDir = join(tempDir, "work");
		const engineBin = writeTestEngine(tempDir);

		const finishFirst = Promise.withResolvers<void>();
		const finishExtra = Promise.withResolvers<void>();
		const afterCancelHeartbeat = Promise.withResolvers<void>();
		const nextPoll = Promise.withResolvers<void>();
		const parked = Promise.withResolvers<Response>();

		const fetchedKeys: string[] = [];
		const renderedFrames: [number, number][] = [];
		let runningAfterCancel: Array<{ taskId: string; phase: string }> = [];
		let workCalls = 0;
		let materializedPrefetch = false;
		let cancelSent = false;

		const server = Bun.serve({
			port: 0,
			async fetch(req) {
				const { pathname } = new URL(req.url);
				if (pathname === "/work") {
					const body = (await req.json()) as { prefetch?: boolean };
					workCalls++;
					if (workCalls === 1) {
						return Response.json({ task: firstTask, finished: [] });
					}
					if (body.prefetch && workCalls === 2) {
						return Response.json({ task: prefetchedTask, finished: [] });
					}
					nextPoll.resolve();
					return parked.promise;
				}
				if (pathname === "/heartbeat") {
					const body = (await req.json()) as {
						running: Array<{ taskId: string; phase: string }>;
					};
					if (
						materializedPrefetch &&
						!cancelSent &&
						body.running.some(
							(item) =>
								item.taskId === prefetchedTask.taskId &&
								item.phase === "reserved",
						)
					) {
						cancelSent = true;
						return Response.json({
							finished: [],
							cancel: [prefetchedTask.taskId],
						});
					}
					if (cancelSent) {
						runningAfterCancel = body.running.map(({ taskId, phase }) => ({
							taskId,
							phase,
						}));
						afterCancelHeartbeat.resolve();
					}
					return Response.json({ finished: [], cancel: [] });
				}
				if (pathname === "/engine-gate") {
					const body = (await req.json()) as { frames: [number, number] };
					renderedFrames.push(body.frames);
					if (renderedFrames.length === 1) {
						await finishFirst.promise;
					} else {
						nextPoll.resolve();
						await finishExtra.promise;
					}
					return new Response("ok");
				}
				if (req.method === "GET" && pathname.startsWith("/test/")) {
					fetchedKeys.push(pathname);
					if (pathname === "/test/src/chunk-1.bin") {
						materializedPrefetch = true;
					}
					return new Response("x");
				}
				if (req.method === "PUT" && pathname.startsWith("/test/")) {
					return new Response(null, {
						status: 200,
						headers: { etag: '"e1"' },
					});
				}
				return Response.json({ ok: true });
			},
		});

		const workerProc = spawnRealWorker(server.url.origin, workDir, engineBin);
		try {
			await afterCancelHeartbeat.promise;
			expect(
				runningAfterCancel.some(
					(item) => item.taskId === prefetchedTask.taskId,
				),
			).toBe(false);

			finishFirst.resolve();
			await nextPoll.promise;

			workerProc.kill("SIGTERM");
			const exitCode = await workerProc.exited;
			const stderr = await new Response(workerProc.stderr).text();

			expect(exitCode).toBe(0);
			expect(stderr).toBe("");
			expect(renderedFrames).toEqual([firstTask.frames]);
			expect(fetchedKeys).toContain("/test/src/chunk-1.bin");
			expect(workCalls).toBe(3);
		} finally {
			finishFirst.resolve();
			finishExtra.resolve();
			parked.resolve(Response.json({ task: null, finished: [] }));
			if (workerProc.exitCode === null) {
				workerProc.kill("SIGKILL");
				await workerProc.exited;
			}
			server.stop(true);
			rmSync(tempDir, { recursive: true, force: true });
		}
	});

	test("drops a prefetched task cancelled before its /work response arrives", async () => {
		const firstTask = makeVideoTask(0);
		const prefetchedTask = makeVideoTask(1);
		const tempDir = mkdtempSync(join(tmpdir(), "rf-worker-prefetch-"));
		const workDir = join(tempDir, "work");
		const engineBin = writeTestEngine(tempDir);

		const finishFirst = Promise.withResolvers<void>();
		const finishExtra = Promise.withResolvers<void>();
		const releasePrefetch = Promise.withResolvers<Response>();
		const cancelProcessed = Promise.withResolvers<void>();
		const nextPoll = Promise.withResolvers<void>();
		const parked = Promise.withResolvers<Response>();

		const fetchedKeys: string[] = [];
		const renderedFrames: [number, number][] = [];
		let workCalls = 0;
		let prefetchPending = false;
		let cancelSent = false;

		const server = Bun.serve({
			port: 0,
			async fetch(req) {
				const { pathname } = new URL(req.url);
				if (pathname === "/work") {
					const body = (await req.json()) as { prefetch?: boolean };
					workCalls++;
					if (workCalls === 1) {
						return Response.json({ task: firstTask, finished: [] });
					}
					if (body.prefetch && workCalls === 2) {
						prefetchPending = true;
						return releasePrefetch.promise;
					}
					nextPoll.resolve();
					return parked.promise;
				}
				if (pathname === "/heartbeat") {
					if (prefetchPending && !cancelSent) {
						cancelSent = true;
						return Response.json({
							finished: [],
							cancel: [prefetchedTask.taskId],
						});
					}
					if (cancelSent) {
						cancelProcessed.resolve();
					}
					return Response.json({ finished: [], cancel: [] });
				}
				if (pathname === "/engine-gate") {
					const body = (await req.json()) as { frames: [number, number] };
					renderedFrames.push(body.frames);
					if (renderedFrames.length === 1) {
						await finishFirst.promise;
					} else {
						nextPoll.resolve();
						await finishExtra.promise;
					}
					return new Response("ok");
				}
				if (req.method === "GET" && pathname.startsWith("/test/")) {
					fetchedKeys.push(pathname);
					return new Response("x");
				}
				if (req.method === "PUT" && pathname.startsWith("/test/")) {
					return new Response(null, {
						status: 200,
						headers: { etag: '"e1"' },
					});
				}
				return Response.json({ ok: true });
			},
		});

		const workerProc = spawnRealWorker(server.url.origin, workDir, engineBin);
		try {
			await cancelProcessed.promise;
			releasePrefetch.resolve(
				Response.json({ task: prefetchedTask, finished: [] }),
			);
			finishFirst.resolve();
			await nextPoll.promise;

			workerProc.kill("SIGTERM");
			const exitCode = await workerProc.exited;
			const stderr = await new Response(workerProc.stderr).text();

			expect(exitCode).toBe(0);
			expect(stderr).toBe("");
			expect(renderedFrames).toEqual([firstTask.frames]);
			expect(fetchedKeys).toEqual(["/test/src/chunk-0.bin"]);
			expect(workCalls).toBe(3);
		} finally {
			finishFirst.resolve();
			finishExtra.resolve();
			releasePrefetch.resolve(Response.json({ task: null, finished: [] }));
			parked.resolve(Response.json({ task: null, finished: [] }));
			if (workerProc.exitCode === null) {
				workerProc.kill("SIGKILL");
				await workerProc.exited;
			}
			server.stop(true);
			rmSync(tempDir, { recursive: true, force: true });
		}
	});
});
