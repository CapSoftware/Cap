import { afterEach, describe, expect, test } from "bun:test";
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	utimesSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { FileSpec } from "./materialize";
import type { AudioTask } from "./protocol";
import {
	audioCacheKey,
	audioTaskCacheKey,
	cacheMetaKey,
	cachePayloadKey,
	KeyedSingleFlight,
	LocalRenderCache,
	layoutVideoBlocks,
	RenderCache,
	sliceRawVideo,
	transcodeCacheKey,
	type VideoKeyInput,
	validateAudioMeta,
	validateVideoMeta,
	videoCacheKey,
	videoTaskCacheKey,
	writeLayoutPayload,
} from "./render-cache";

const roots: string[] = [];

function tempRoot(name = "cap-render-cache-") {
	const root = mkdtempSync(join(tmpdir(), name));
	roots.push(root);
	return root;
}

afterEach(() => {
	for (const root of roots.splice(0))
		rmSync(root, { recursive: true, force: true });
});

const source: FileSpec = {
	path: "content/display.mp4",
	key: "recording/display.mp4",
	size: 1000,
	ranges: [
		[500, 600],
		[0, 100],
	],
	etag: '"abc"',
};

const baseVideo = {
	fps: 30,
	resolution: [1920, 1080] as [number, number],
	bpp: 0.3,
	frames: [0, 30] as [number, number],
	threads: 8,
	files: [source],
	audio: {
		first: 0,
		end: 10,
		fps: 30,
		files: [source],
	},
};

function videoDraft(overrides: Record<string, unknown> = {}) {
	const sizes = [100, 100, 100];
	const bytes = 400;
	return {
		toolVersion: "test-tool",
		encoder: "libx264",
		fps: 30,
		frames: [0, 3] as [number, number],
		width: 1920,
		height: 1080,
		sizes,
		keyframes: [0],
		extradata: "AAAA",
		videoBytes: 300,
		videoRuns: [{ first: 0, count: 3, offset: 0 }],
		audioRuns: [{ first: 0, count: 1, offset: 300 }],
		videoBlocks: [{ rawStart: 0, rawEnd: 300, payloadOffset: 0 }],
		audioPackets: [0, 1] as [number, number],
		bytes,
		...overrides,
	};
}

class MemoryStore {
	readonly objects = new Map<
		string,
		{ body: Uint8Array; modifiedAt: number; contentType?: string }
	>();
	readonly deleted: string[] = [];
	clock = 1;
	failGet = false;
	failPut = false;

	private wrap(body: Uint8Array | string) {
		return typeof body === "string"
			? new TextEncoder().encode(body)
			: body.slice();
	}

	async head(key: string) {
		const entry = this.objects.get(key);
		return entry ? { size: entry.body.byteLength } : null;
	}

	async get(key: string) {
		if (this.failGet) throw new Error("storage unavailable");
		const entry = this.objects.get(key);
		if (!entry) throw new Error(`missing ${key}`);
		return entry.body.slice();
	}

	async put(key: string, body: Uint8Array | string, contentType?: string) {
		if (this.failPut) throw new Error("storage write failed");
		this.objects.set(key, {
			body: this.wrap(body),
			modifiedAt: this.clock++,
			contentType,
		});
	}

	async delete(key: string) {
		this.deleted.push(key);
		this.objects.delete(key);
	}

	async list(prefix = "") {
		return [...this.objects.entries()]
			.filter(([key]) => key.startsWith(prefix))
			.sort(([a], [b]) => (a < b ? -1 : 1))
			.map(([key, entry]) => ({ key, modifiedAt: entry.modifiedAt }));
	}
}

describe("cache keys", () => {
	test("are deterministic across source order and merged ranges", () => {
		const key = videoCacheKey(baseVideo, {
			RF_CACHE_TOOL_VERSION: "tool",
			RF_ENCODER: "libx264",
		});
		expect(key).toMatch(/^[0-9a-f]{64}$/);
		const reordered = videoCacheKey(
			{
				...baseVideo,
				files: [
					{
						...source,
						ranges: [
							[500, 550],
							[0, 100],
							[540, 600],
						],
						etag: '"abc"',
					},
				],
				audio: {
					...(baseVideo.audio as NonNullable<typeof baseVideo.audio>),
					files: [
						{
							...source,
							ranges: [
								[500, 600],
								[0, 100],
							],
						},
					],
				},
			},
			{ RF_CACHE_TOOL_VERSION: "tool", RF_ENCODER: "libx264" },
		);
		expect(reordered).toBe(key);
	});

	test("invalidate on source bytes, settings, audio inputs and tool versions", () => {
		const env = { RF_CACHE_TOOL_VERSION: "tool", RF_ENCODER: "libx264" };
		const key = videoCacheKey(baseVideo, env);
		const variants: VideoKeyInput[] = [
			{ ...baseVideo, files: [{ ...source, key: "recording/other.mp4" }] },
			{ ...baseVideo, files: [{ ...source, size: 1001 }] },
			{ ...baseVideo, files: [{ ...source, ranges: [[0, 101]] }] },
			{ ...baseVideo, files: [{ ...source, etag: '"def"' }] },
			{ ...baseVideo, fps: 60 },
			{ ...baseVideo, resolution: [1280, 720] as [number, number] },
			{ ...baseVideo, bpp: 0.15 },
			{ ...baseVideo, frames: [0, 31] as [number, number] },
			{ ...baseVideo, threads: 4 },
			{ ...baseVideo, audio: null },
			{
				...baseVideo,
				audio: { ...baseVideo.audio, first: 1 },
			},
			{
				...baseVideo,
				audio: { ...baseVideo.audio, end: 11 },
			},
			{
				...baseVideo,
				audio: { ...baseVideo.audio, files: [{ ...source, etag: '"x"' }] },
			},
		];
		for (const variant of variants) {
			expect(videoCacheKey(variant, env)).not.toBe(key);
		}
		expect(
			videoCacheKey(baseVideo, { ...env, RF_CACHE_TOOL_VERSION: "tool2" }),
		).not.toBe(key);
		expect(
			videoCacheKey(baseVideo, { ...env, RF_ENCODER: "h264_nvenc" }),
		).not.toBe(key);
	});

	test("audio and transcode keys cover ranges, preroll, size and encoder", () => {
		const env = { RF_CACHE_TOOL_VERSION: "tool" };
		const base = {
			fps: 30,
			section: [0, 48000] as [number, number],
			preroll: 0,
			files: [source],
		};
		const key = audioCacheKey(base, env);
		expect(audioCacheKey({ ...base, section: [0, 96000] }, env)).not.toBe(key);
		expect(audioCacheKey({ ...base, preroll: 1024 }, env)).not.toBe(key);
		expect(
			audioCacheKey({ ...base, files: [{ ...source, etag: '"z"' }] }, env),
		).not.toBe(key);
		expect(
			audioCacheKey(base, { ...env, RF_CACHE_TOOL_VERSION: "tool2" }),
		).not.toBe(key);

		const transcode = {
			source: "recording/raw.webm",
			sourceSize: 100,
			keyframeSeconds: 1,
		};
		const transcodeEnv = { RF_CACHE_TOOL_VERSION: "tool" };
		const transcodeKey = transcodeCacheKey(transcode, transcodeEnv);
		expect(
			transcodeCacheKey({ ...transcode, sourceSize: 101 }, transcodeEnv),
		).not.toBe(transcodeKey);
		expect(
			transcodeCacheKey(
				{ ...transcode, source: "recording/other.webm" },
				transcodeEnv,
			),
		).not.toBe(transcodeKey);
		expect(
			transcodeCacheKey({ ...transcode, keyframeSeconds: 2 }, transcodeEnv),
		).not.toBe(transcodeKey);
		expect(
			transcodeCacheKey(transcode, {
				...transcodeEnv,
				RF_TRANSCODE_ENCODER: "libx264",
			}),
		).not.toBe(transcodeKey);
	});

	test("worker fallbacks agree with explicit task keys for video without audio", () => {
		const env = { RF_CACHE_TOOL_VERSION: "tool", RF_ENCODER: "libx264" };
		const task = {
			kind: "video" as const,
			taskId: "job:v0",
			jobId: "job",
			chunk: 0,
			fps: 30,
			resolution: [1920, 1080] as [number, number],
			bpp: 0.3,
			frames: [0, 30] as [number, number],
			threads: 8,
			files: [source],
			upload: {
				key: "out/job.mp4",
				uploadId: "upload",
				firstPart: 2,
				partLimit: 10,
				partTarget: 1,
				stashKey: "stash/job/c0",
			},
			audio: null,
			hls: null,
		};
		expect(videoTaskCacheKey(task, env)).toBe(
			videoCacheKey(
				{
					fps: 30,
					resolution: [1920, 1080],
					bpp: 0.3,
					frames: [0, 30],
					threads: 8,
					files: [source],
					audio: null,
				},
				env,
			),
		);
		const audioTask: AudioTask = {
			kind: "audio",
			taskId: "job:a0",
			jobId: "job",
			section: 0,
			fps: 30,
			range: [0, 48000],
			preroll: 0,
			files: [source],
		};
		expect(audioTaskCacheKey(audioTask, env)).toBe(
			audioCacheKey(
				{
					fps: 30,
					section: [0, 48000],
					preroll: 0,
					files: [source],
				},
				env,
			),
		);
	});
});

describe("local chunk cache", () => {
	test("stores and loads verified entries atomically", () => {
		const root = tempRoot();
		const cache = new LocalRenderCache(root);
		const sourcePath = join(root, "payload.bin");
		const payload = new Uint8Array(400).fill(7);
		writeFileSync(sourcePath, payload);
		const key = videoCacheKey(baseVideo);
		const stored = cache.put("video", key, sourcePath, videoDraft());
		expect(stored.meta.kind).toBe("video");
		expect(stored.meta.bytes).toBe(payload.byteLength);
		expect(stored.meta.sha256).toBe(
			validateVideoMeta(stored.meta, key)?.sha256 ?? "",
		);
		const lookup = cache.lookup("video", key);
		expect(lookup?.meta).toEqual(stored.meta);
		expect(readFileSync(lookup?.path ?? "")).toEqual(Buffer.from(payload));
		expect(cache.stats()).toEqual({ entries: 1, bytes: payload.byteLength });
		expect(
			readdirSync(join(root, "v1", "video", key)).filter((name) =>
				name.startsWith(".tmp"),
			),
		).toEqual([]);
		cache.remove("video", key);
		expect(cache.lookup("video", key)).toBeNull();
	});

	test("rejects and removes truncated, corrupted and malformed entries", () => {
		const root = tempRoot();
		const cache = new LocalRenderCache(root);
		const sourcePath = join(root, "payload.bin");
		writeFileSync(sourcePath, new Uint8Array(400).fill(3));
		const key = videoCacheKey(baseVideo);
		cache.put("video", key, sourcePath, videoDraft());
		const payloadPath = cache.payloadPath("video", key);
		writeFileSync(payloadPath, new Uint8Array(10));
		expect(cache.lookup("video", key)).toBeNull();
		expect(existsSync(join(root, "v1", "video", key))).toBe(false);

		cache.put("video", key, sourcePath, videoDraft());
		const corrupted = new Uint8Array(400).fill(3);
		corrupted[200] = 9;
		writeFileSync(payloadPath, corrupted);
		expect(cache.lookup("video", key)).toBeNull();

		cache.put("video", key, sourcePath, videoDraft());
		writeFileSync(cache.metaPath("video", key), "{not json");
		expect(cache.lookup("video", key)).toBeNull();

		cache.put("video", key, sourcePath, videoDraft());
		expect(() =>
			cache.putBytes(
				"video",
				key,
				new Uint8Array(400),
				cache.lookup("video", key)?.meta,
			),
		).toThrow();
		expect(() =>
			cache.putBytes(
				"video",
				key,
				new Uint8Array(399),
				cache.lookup("video", key)?.meta,
			),
		).toThrow();
	});

	test("validates metadata shape before serving an entry", () => {
		const key = videoCacheKey(baseVideo);
		expect(
			validateVideoMeta(
				{
					kind: "video",
					formatVersion: 1,
					key,
					toolVersion: "x",
					encoder: "x",
					createdAt: 1,
					fps: 30,
					frames: [0, 3],
					width: 10,
					height: 10,
					sizes: [10],
					keyframes: [0],
					extradata: "",
					videoBytes: 10,
					bytes: 10,
					sha256: "a".repeat(64),
					videoRuns: [],
					audioRuns: [],
					videoBlocks: [{ rawStart: 0, rawEnd: 10, payloadOffset: 0 }],
					audioPackets: null,
				},
				key,
			),
		).toBeNull();
		expect(
			validateAudioMeta(
				{
					kind: "audio",
					formatVersion: 1,
					key,
					toolVersion: "x",
					encoder: "aac",
					createdAt: 1,
					bytes: 10,
					sha256: "b".repeat(64),
					firstPacket: 0,
					sizes: [4, 6],
					extradata: "",
				},
				"other-key",
			),
		).toBeNull();
	});

	test("concurrent writers leave a valid entry and single-flight builds once", async () => {
		const root = tempRoot();
		const cache = new LocalRenderCache(root);
		const key = videoCacheKey(baseVideo);
		const a = join(root, "a.bin");
		const b = join(root, "b.bin");
		writeFileSync(a, new Uint8Array(400).fill(1));
		writeFileSync(b, new Uint8Array(400).fill(2));
		const results = await Promise.all([
			Promise.resolve().then(() => cache.put("video", key, a, videoDraft())),
			Promise.resolve().then(() => cache.put("video", key, b, videoDraft())),
		]);
		expect(results).toHaveLength(2);
		const lookup = cache.lookup("video", key);
		expect(lookup).not.toBeNull();
		const payload = readFileSync(lookup?.path ?? "");
		expect(payload.byteLength).toBe(400);
		expect(
			readdirSync(join(root, "v1", "video", key)).filter((name) =>
				name.startsWith(".tmp"),
			),
		).toEqual([]);

		const flight = new KeyedSingleFlight<string>();
		const gate = Promise.withResolvers<string>();
		let calls = 0;
		const build = () => {
			calls++;
			return gate.promise;
		};
		const first = flight.run("k", build);
		const second = flight.run("k", build);
		const third = flight.run("k", build);
		gate.resolve("value");
		const outcomes = await Promise.all([first, second, third]);
		expect(calls).toBe(1);
		expect(outcomes.filter((outcome) => outcome.ran)).toHaveLength(1);
		expect(outcomes.map((outcome) => outcome.value)).toEqual([
			"value",
			"value",
			"value",
		]);

		const failed = Promise.withResolvers<string>();
		let failingCalls = 0;
		const failing = flight.run("retry", () => {
			failingCalls++;
			return failed.promise;
		});
		const waiter = flight.run("retry", async () => {
			failingCalls++;
			return "recovered";
		});
		failed.reject(new Error("boom"));
		await expect(failing).rejects.toThrow("boom");
		expect((await waiter).value).toBe("recovered");
		expect(failingCalls).toBe(2);
	});

	test("file locks are exclusive and stale locks are reclaimed", async () => {
		const root = tempRoot();
		const cache = new LocalRenderCache(root);
		const key = videoCacheKey(baseVideo);
		const lock = cache.tryLock("video", key);
		expect(lock).not.toBeNull();
		expect(cache.tryLock("video", key)).toBeNull();
		const waiting = await cache.acquireLock("video", key, 0);
		expect(waiting).toEqual({ owned: false, ready: false });
		lock?.release();
		lock?.release();
		expect(cache.tryLock("video", key)).not.toBeNull();

		const stale = join(root, "locks", `video-${key}.lock`);
		writeFileSync(stale, "999999:1");
		const reclaimed = cache.tryLock("video", key);
		expect(reclaimed).not.toBeNull();
		reclaimed?.release();
	});

	test("refuses to hand back an entry evicted by a tighter size cap", () => {
		const root = tempRoot();
		const cache = new LocalRenderCache(root, 50);
		const sourcePath = join(root, "payload.bin");
		writeFileSync(sourcePath, new Uint8Array(100).fill(1));
		const key = videoCacheKey(baseVideo);
		expect(() =>
			cache.put(
				"video",
				key,
				sourcePath,
				videoDraft({
					frames: [0, 1],
					sizes: [100],
					keyframes: [0],
					videoBytes: 100,
					bytes: 100,
					videoRuns: [{ first: 0, count: 1, offset: 0 }],
					audioRuns: [],
					videoBlocks: [{ rawStart: 0, rawEnd: 100, payloadOffset: 0 }],
				}),
			),
		).toThrow("size cap");
		expect(cache.lookup("video", key)).toBeNull();
	});

	test("evicts least recently used entries and garbage collects leftovers", () => {
		const root = tempRoot();
		const cache = new LocalRenderCache(root, 100_000);
		const sourcePath = join(root, "payload.bin");
		writeFileSync(sourcePath, new Uint8Array(100).fill(1));
		const keys = [0, 1, 2].map((index) =>
			videoCacheKey({
				...baseVideo,
				frames: [index * 30, (index + 1) * 30],
			}),
		);
		for (const key of keys) {
			cache.put(
				"video",
				key,
				sourcePath,
				videoDraft({
					frames: [0, 1],
					sizes: [100],
					keyframes: [0],
					videoBytes: 100,
					bytes: 100,
					videoRuns: [{ first: 0, count: 1, offset: 0 }],
					audioRuns: [],
					videoBlocks: [{ rawStart: 0, rawEnd: 100, payloadOffset: 0 }],
				}),
			);
		}
		const now = Date.now() / 1000;
		for (const [index, key] of keys.entries()) {
			const time = new Date((now - 100 + index) * 1000);
			utimesSync(cache.payloadPath("video", key), time, time);
			utimesSync(cache.metaPath("video", key), time, time);
		}
		const evicted = cache.evict(250);
		expect(evicted.removed).toBe(1);
		expect(cache.lookup("video", keys[0] ?? "")).toBeNull();
		expect(cache.lookup("video", keys[1] ?? "")).not.toBeNull();
		expect(cache.lookup("video", keys[2] ?? "")).not.toBeNull();

		const orphan = join(root, "v1", "video", "orphan");
		mkdirSync(orphan, { recursive: true });
		mkdirSync(join(root, "v1", "audio"), { recursive: true });
		writeFileSync(join(root, "v1", "audio", ".tmp-junk"), "partial");
		mkdirSync(join(root, "locks"), { recursive: true });
		writeFileSync(join(root, "locks", "video-dead.lock"), "999999:1");
		cache.gc();
		expect(existsSync(orphan)).toBe(false);
		expect(existsSync(join(root, "v1", "audio", ".tmp-junk"))).toBe(false);
		expect(existsSync(join(root, "locks", "video-dead.lock"))).toBe(false);
	});
});

describe("remote cache backend", () => {
	test("stores to the object store, imports with checksum validation and invalidates corruption", async () => {
		const env = {
			RF_CACHE_DIR: tempRoot(),
			RF_CACHE_REMOTE: "1",
			RF_CACHE_TOOL_VERSION: "tool",
			RF_ENCODER: "libx264",
		};
		const store = new MemoryStore();
		const cache = new RenderCache({
			root: env.RF_CACHE_DIR,
			env,
			remote: store,
		});
		const sourcePath = join(env.RF_CACHE_DIR, "payload.bin");
		const payload = new Uint8Array(400).fill(5);
		writeFileSync(sourcePath, payload);
		const key = videoCacheKey(baseVideo, env);
		const stored = await cache.store("video", key, sourcePath, videoDraft());
		expect(store.objects.has(cachePayloadKey("video", key))).toBe(true);
		expect(store.objects.has(cacheMetaKey("video", key))).toBe(true);

		const otherRoot = tempRoot();
		const reader = new RenderCache({
			root: otherRoot,
			env,
			remote: store,
		});
		const remote = await reader.lookupRemote("video", key);
		expect(remote?.meta).toEqual(stored.meta);
		expect(remote?.payloadKey).toBe(cachePayloadKey("video", key));
		const imported = await reader.importLocal("video", key);
		expect(imported?.meta).toEqual(stored.meta);
		expect(readFileSync(imported?.path ?? "")).toEqual(Buffer.from(payload));
		expect(reader.lookupLocal("video", key)).not.toBeNull();

		const thirdRoot = tempRoot();
		const corruptReader = new RenderCache({
			root: thirdRoot,
			env,
			remote: store,
		});
		const mapping = store.objects.get(cachePayloadKey("video", key));
		if (!mapping) throw new Error("missing payload");
		mapping.body[10] = 99;
		expect(await corruptReader.importLocal("video", key)).toBeNull();
		expect(store.objects.has(cachePayloadKey("video", key))).toBe(false);
		expect(store.objects.has(cacheMetaKey("video", key))).toBe(false);

		await cache.store("video", key, sourcePath, videoDraft());
		const remoteEntry = store.objects.get(cachePayloadKey("video", key));
		if (!remoteEntry) throw new Error("missing payload");
		store.objects.set(cachePayloadKey("video", key), {
			...remoteEntry,
			body: remoteEntry.body.subarray(0, 10),
		});
		const fourthRoot = tempRoot();
		const truncatedReader = new RenderCache({
			root: fourthRoot,
			env,
			remote: store,
		});
		expect(await truncatedReader.lookupRemote("video", key)).toBeNull();
		expect(store.objects.has(cacheMetaKey("video", key))).toBe(false);
		expect(await truncatedReader.lookupRemote("video", key)).toBeNull();
	});

	test("falls back to local storage when remote reads or writes fail", async () => {
		const env = {
			RF_CACHE_DIR: tempRoot(),
			RF_CACHE_REMOTE: "1",
			RF_CACHE_TOOL_VERSION: "tool",
			RF_ENCODER: "libx264",
		};
		const store = new MemoryStore();
		store.failPut = true;
		const cache = new RenderCache({
			root: env.RF_CACHE_DIR,
			env,
			remote: store,
		});
		const sourcePath = join(env.RF_CACHE_DIR, "payload.bin");
		writeFileSync(sourcePath, new Uint8Array(400).fill(2));
		const key = videoCacheKey(baseVideo, env);
		const stored = await cache.store("video", key, sourcePath, videoDraft());
		expect(cache.lookupLocal("video", key)?.meta).toEqual(stored.meta);
		expect(store.objects.size).toBe(0);
		store.failPut = false;
		store.failGet = true;
		const other = new RenderCache({
			root: tempRoot(),
			env,
			remote: store,
		});
		expect(await other.lookupRemote("video", key)).toBeNull();
		expect(await other.fetchPayload("video", key)).toBeNull();
	});

	test("evicts oldest remote entries under a byte cap", async () => {
		const env = {
			RF_CACHE_DIR: tempRoot(),
			RF_CACHE_REMOTE: "1",
			RF_CACHE_TOOL_VERSION: "tool",
			RF_ENCODER: "libx264",
		};
		const store = new MemoryStore();
		const cache = new RenderCache({
			root: env.RF_CACHE_DIR,
			env,
			remote: store,
		});
		const sourcePath = join(env.RF_CACHE_DIR, "payload.bin");
		writeFileSync(sourcePath, new Uint8Array(100).fill(1));
		const keys: string[] = [];
		for (let index = 0; index < 3; index++) {
			const key = videoCacheKey(
				{ ...baseVideo, frames: [index * 30, (index + 1) * 30] },
				env,
			);
			keys.push(key);
			await cache.store(
				"video",
				key,
				sourcePath,
				videoDraft({
					frames: [0, 1],
					sizes: [100],
					keyframes: [0],
					videoBytes: 100,
					bytes: 100,
					videoRuns: [{ first: 0, count: 1, offset: 0 }],
					audioRuns: [],
					videoBlocks: [{ rawStart: 0, rawEnd: 100, payloadOffset: 0 }],
				}),
			);
		}
		const total = [...store.objects.values()].reduce(
			(sum, entry) => sum + entry.body.byteLength,
			0,
		);
		const result = await cache.evictRemote(total - 1);
		expect(result.removed).toBe(1);
		expect(store.objects.has(cacheMetaKey("video", keys[0] ?? ""))).toBe(false);
		expect(store.objects.has(cacheMetaKey("video", keys[2] ?? ""))).toBe(true);
	});
});

describe("cached payload helpers", () => {
	test("slice raw video across interleaved audio blocks and rebuild payload bytes", () => {
		const raw = Uint8Array.from({ length: 30 }, (_, index) => index);
		const audio = Uint8Array.from([200, 201, 202, 203, 204]);
		const root = tempRoot();
		const rawPath = join(root, "raw.h264");
		const payloadPath = join(root, "payload.bin");
		writeFileSync(rawPath, raw);
		const segments: {
			file?: { path: string; start: number; end: number };
			bytes?: Uint8Array;
		}[] = [
			{ file: { path: rawPath, start: 0, end: 10 } },
			{ bytes: audio },
			{ file: { path: rawPath, start: 10, end: 30 } },
		];
		writeLayoutPayload(segments, payloadPath, rawPath);
		const payload = new Uint8Array(readFileSync(payloadPath));
		expect(payload.byteLength).toBe(35);
		expect(payload.subarray(0, 10)).toEqual(Buffer.from(raw.subarray(0, 10)));
		expect(payload.subarray(10, 15)).toEqual(Buffer.from(audio));
		expect(payload.subarray(15)).toEqual(Buffer.from(raw.subarray(10)));
		const blocks = layoutVideoBlocks(segments);
		expect(blocks).toEqual([
			{ rawStart: 0, rawEnd: 10, payloadOffset: 0 },
			{ rawStart: 10, rawEnd: 30, payloadOffset: 15 },
		]);
		expect(sliceRawVideo(payload, blocks, 0, 30)).toEqual(raw);
		expect(sliceRawVideo(payload, blocks, 5, 25)).toEqual(raw.subarray(5, 25));
		expect(() => sliceRawVideo(payload, blocks, 0, 31)).toThrow();
	});
});
