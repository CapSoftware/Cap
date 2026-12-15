import { randomUUID } from "node:crypto";
import { mkdirSync, rmSync } from "node:fs";
import { availableParallelism, hostname } from "node:os";
import { join } from "node:path";
import { Engine, processCpuSeconds, sampleThreads } from "./engine";
import { segmentHeader } from "./fmp4";
import { closesSegment, segmentKey } from "./hls";
import { type FetchStats, ProjectCache } from "./materialize";
import type { Run } from "./mp4";
import {
	type AudioResultMeta,
	type AudioTask,
	MIN_PART,
	type SegmentReport,
	type TaskTimings,
	type TranscodeTask,
	type VideoResult,
	type VideoTask,
	type WorkItem,
} from "./protocol";
import {
	type AudioCacheMeta,
	audioTaskCacheKey,
	cacheEnabled,
	cacheRootDir,
	cacheToolVersion,
	copyCachedFile,
	KeyedSingleFlight,
	type LockHandle,
	layoutVideoBlocks,
	RenderCache,
	type TranscodeCacheMeta,
	transcodeTaskCacheKey,
	type VideoCacheMeta,
	videoTaskCacheKey,
	writeLayoutPayload,
	writeRawVideoFile,
} from "./render-cache";
import { mediaS3ConfigFromEnv, S3, s3ConfigFromEnv } from "./s3";
import { stashBytes } from "./stitch";
import {
	canRemux,
	encodedSeconds,
	probeArgs,
	remuxArgs,
	sourceSizeError,
	transcodeArgs,
} from "./transcode";

const s3 = new S3(mediaS3ConfigFromEnv());
/** The farm's own bucket, for chunk stashes (see stitch.ts). */
const stashS3 = new S3(s3ConfigFromEnv());
const COORDINATOR = (
	process.env.RF_COORDINATOR_URL ?? "http://127.0.0.1:8080"
).replace(/\/$/, "");
const TOKEN = process.env.RF_TOKEN ?? "";
const ENGINE_BIN = process.env.RF_ENGINE_BIN ?? "cap-render-farm";
const WORK_DIR = process.env.RF_WORK_DIR ?? "/tmp/rf-worker";
const CPUS = Number(process.env.RF_CPUS ?? availableParallelism());
// Measured best on one L4 with 8 vCPUs (g6.2xlarge): 5 render slots overlap
// decode latency; 4 Studio Sound lanes use the otherwise idle cores.
const SLOTS = Number(process.env.RF_SLOTS ?? 5);
const THREADS = Math.max(1, Math.floor(CPUS / SLOTS));
// CPU-only audio lanes next to the GPU slots: with frames kept on the GPU the
// host cores sit idle, and Studio Sound sections are pure CPU work. When set,
// the GPU slots only take video.
const AUDIO_SLOTS = Number(process.env.RF_AUDIO_SLOTS ?? 4);
const SLOT_KINDS = AUDIO_SLOTS > 0 ? ["video"] : undefined;
const PREFETCH_LEAD_MS = Number(process.env.RF_PREFETCH_LEAD_MS ?? 2500);
const AUDIO_NICE = Number(process.env.RF_AUDIO_NICE ?? 10);
// A video engine that reports no frames for this long is hung (driver or
// decoder stall): kill it so the chunk fails over instead of waiting forever.
const STALL_MS = Number(process.env.RF_STALL_MS ?? 30_000);
// Recycle an engine whose device has less free VRAM than this after a task,
// so a slow leak can never grow into CUDA_ERROR_OUT_OF_MEMORY mid-export.
const MIN_FREE_VRAM_MB = Number(process.env.RF_MIN_FREE_VRAM_MB ?? 3000);
let degradedFailures: number[] = [];
const WORKER_ID = `${process.env.RF_WORKER_NAME ?? hostname()}-${randomUUID().slice(0, 6)}`;
const SERVICE = process.env.RF_SERVICE ?? "local";
const headers = {
	"content-type": "application/json",
	...(TOKEN ? { authorization: `Bearer ${TOKEN}` } : {}),
};

/**
 * Engine environment. Decoder readahead stays off by default: with it on,
 * the first chunk of a clip can hold the recording's opening frame for
 * seconds, because the readahead window overfills the decoder's frame cache
 * before the first request and every later request falls behind it.
 */
function engineEnv(env: Record<string, string | undefined>) {
	return {
		LP_NUM_THREADS: String(THREADS),
		RAYON_NUM_THREADS: String(THREADS),
		CAP_EXPORT_DISABLE_ZERO_COPY: "1",
		CAP_RENDER_LOOP_STATS: "1",
		CAP_DECODER_READAHEAD: env.CAP_DECODER_READAHEAD ?? "0",
	};
}

const engines = Array.from(
	{ length: SLOTS + AUDIO_SLOTS },
	(_, slot) =>
		new Engine(
			ENGINE_BIN,
			engineEnv(process.env),
			`slot${slot}`,
			// Studio Sound lanes are CPU-heavy; on a 4 vCPU host they would
			// otherwise starve the render slots' decode/encode threads.
			slot >= SLOTS ? AUDIO_NICE : 0,
		),
);
// GPU slots create their device and a spare layer set at boot, not on the
// first task.
function warm(engine: Engine, slot: number) {
	if (slot < SLOTS) engine.request("warm", {}).catch(() => {});
	return engine;
}
engines.forEach(warm);
const caches = new Map<string, ProjectCache>();
const renderCache = new RenderCache({
	root: cacheRootDir(process.env, join(WORK_DIR, "cache")),
	env: process.env,
	remote: stashS3,
});
const videoFlights = new KeyedSingleFlight<ResolvedVideo | null>();
const audioFlights = new KeyedSingleFlight<ResolvedAudio | null>();

type FreshVideoResult = {
	width: number;
	height: number;
	sizes: number[];
	keyframes: number[];
	extradata: string;
	bytes: number;
	timings: Record<string, number>;
};

type FreshVideoPlan = {
	videoRuns: Run[];
	audioRuns: Run[];
	segments: Segment[];
	bytes: number;
};

type FreshAudioResult = {
	first_packet: number;
	sizes: number[];
	extradata: string;
	timings: Record<string, number>;
};

type ResolvedVideo = {
	meta: VideoCacheMeta;
	path: string;
	hit: boolean;
	source: "render" | "local" | "remote" | "coalesced";
	persistent: boolean;
};

type ResolvedAudio = {
	meta: AudioCacheMeta;
	path: string;
	hit: boolean;
	source: "render" | "local" | "remote" | "coalesced";
	persistent: boolean;
};

function cacheFor(jobId: string) {
	let cache = caches.get(jobId);
	if (!cache) {
		const root = join(WORK_DIR, jobId);
		mkdirSync(root, { recursive: true });
		cache = new ProjectCache(s3, root);
		caches.set(jobId, cache);
	}
	return cache;
}

function dropJobs(finished: string[]) {
	for (const jobId of finished) {
		const cache = caches.get(jobId);
		if (!cache) continue;
		if (
			[...busy.values()].some(
				(task) => task.kind !== "transcode" && task.jobId === jobId,
			)
		)
			continue;
		cache.close();
		caches.delete(jobId);
		rmSync(join(WORK_DIR, jobId), { recursive: true, force: true });
	}
}

const busy = new Map<number, WorkItem>();
type TranscodeRun = {
	controller: AbortController;
	process?: Bun.Subprocess;
};
const transcoders = new Map<number, TranscodeRun>();

function stopTranscode(slot: number) {
	const run = transcoders.get(slot);
	if (!run) return;
	run.controller.abort(new Error("transcode cancelled"));
	run.process?.kill("SIGKILL");
}
const progress = new Map<
	number,
	{
		taskId: string;
		kind: "video" | "audio" | "transcode";
		frames: number;
		total: number;
		startedAt: number;
		lastProgressAt: number;
	}
>();

async function post(path: string, body: unknown, signal?: AbortSignal) {
	for (let attempt = 0; ; attempt++) {
		try {
			const response = await fetch(`${COORDINATOR}${path}`, {
				method: "POST",
				headers,
				body: JSON.stringify(body),
				signal,
			});
			if (!response.ok) throw new Error(`${path} -> ${response.status}`);
			return response;
		} catch (error) {
			if (attempt >= 5 || signal?.aborted) throw error;
			await Bun.sleep(250 * 2 ** attempt);
		}
	}
}

// Open /work long-polls, aborted when the worker starts draining so the
// coordinator stops handing it tasks it would never run.
const openPolls = new Set<AbortController>();

async function fetchAudio(task: VideoTask) {
	if (!task.audio) return { sizes: [] as number[], data: new Uint8Array() };
	return fetchAudioRange(task.jobId, task.audio.first, task.audio.end);
}

/** AAC packets [from, to) on the global grid; waits until they are rendered. */
async function fetchAudioRange(jobId: string, from: number, to: number) {
	if (to <= from) return { sizes: [] as number[], data: new Uint8Array() };
	const url = `${COORDINATOR}/jobs/${jobId}/audio?from=${from}&to=${to}`;
	for (let attempt = 0; ; attempt++) {
		try {
			const response = await fetch(url, { headers });
			if (!response.ok) throw new Error(`audio -> ${response.status}`);
			const bytes = new Uint8Array(await response.arrayBuffer());
			const view = new DataView(bytes.buffer, bytes.byteOffset);
			const count = view.getUint32(0);
			const sizes = Array.from({ length: count }, (_, index) =>
				view.getUint32(4 + index * 4),
			);
			return { sizes, data: bytes.subarray(4 + count * 4) };
		} catch (error) {
			if (attempt >= 5) throw error;
			await Bun.sleep(500);
		}
	}
}

type Segment = {
	file?: { path: string; start: number; end: number };
	bytes?: Uint8Array;
};

/**
 * Publishes a chunk as HLS media segments while the engine is still encoding
 * it: every finished GOP the engine announces is on disk, so once a segment's
 * worth has accumulated it is wrapped in a moof, muxed with its audio and
 * uploaded. Players can start on chunk 0 seconds after the request.
 */
class SegmentStream {
	private sizes: number[] = [];
	private offsets = [0];
	private start = 0;
	private index = 0;
	private extradata = "";
	private uploads: Promise<void>[] = [];
	private failed: unknown = null;
	firstUploadedMs: number | null = null;

	constructor(
		private task: VideoTask & { hls: NonNullable<VideoTask["hls"]> },
		private path: string,
		private started: number,
	) {}

	onEvent(event: Record<string, unknown>) {
		if (typeof event.extradata === "string") this.extradata = event.extradata;
		const gop = event.gop as { first: number; sizes: number[] } | undefined;
		if (!gop || gop.first !== this.sizes.length) return;
		this.append(gop.sizes);
		if (
			closesSegment(this.start, this.sizes.length, this.task.hls.segmentFrames)
		) {
			this.cut(this.sizes.length, false);
		}
	}

	/** After the engine returns: publish the tail and wait for every upload. */
	async finish(allSizes: number[], extradata: string) {
		this.extradata ||= extradata;
		this.append(allSizes.slice(this.sizes.length));
		if (this.start < this.sizes.length) this.cut(this.sizes.length, true);
		await Promise.all(this.uploads);
		if (this.failed) throw this.failed;
		return this.index;
	}

	private append(sizes: number[]) {
		for (const size of sizes) {
			this.sizes.push(size);
			this.offsets.push((this.offsets[this.offsets.length - 1] ?? 0) + size);
		}
	}

	private cut(end: number, last: boolean) {
		const range: [number, number] = [this.start, end];
		this.start = end;
		const index = this.index++;
		this.uploads.push(
			this.publish(range, index, last).catch((error) => {
				this.failed ??= error;
			}),
		);
	}

	/** First AAC packet at or after output frame `frame` (the layout() rule). */
	private packetAt(frame: number) {
		const audio = this.task.audio;
		if (!audio) return 0;
		const sample = frame * (48_000 / this.task.fps);
		const packet = Math.ceil(sample / 1024) + 1;
		return Math.min(audio.end, Math.max(audio.first, packet));
	}

	private async publish(
		[a, b]: [number, number],
		index: number,
		last: boolean,
	) {
		const task = this.task;
		const first = task.frames[0];
		const video = new Uint8Array(
			await Bun.file(this.path)
				.slice(this.offsets[a] ?? 0, this.offsets[b] ?? 0)
				.arrayBuffer(),
		);
		const packets: [number, number] = task.audio
			? [
					a === 0 ? task.audio.first : this.packetAt(first + a),
					last ? task.audio.end : this.packetAt(first + b),
				]
			: [0, 0];
		const audio = await fetchAudioRange(task.jobId, packets[0], packets[1]);
		const header = segmentHeader({
			sequence: first + a + 1,
			firstFrame: first + a,
			videoSizes: this.sizes.slice(a, b),
			firstPacket: packets[0],
			audioSizes: audio.sizes,
		});
		const body = new Uint8Array(
			header.byteLength + video.byteLength + audio.data.byteLength,
		);
		body.set(header, 0);
		body.set(video, header.byteLength);
		body.set(audio.data, header.byteLength + video.byteLength);
		const key = segmentKey(
			task.hls.prefix,
			task.chunk,
			task.upload.firstPart,
			index,
		);
		await s3.put(key, body, "video/iso.segment");
		this.firstUploadedMs ??= performance.now() - this.started;
		const report: SegmentReport = {
			chunk: task.chunk,
			index,
			frames: [first + a, first + b],
			key,
			last,
			extradata: this.extradata,
		};
		await post(`/tasks/${encodeURIComponent(task.taskId)}/segment`, report);
	}
}

/**
 * Video samples interleaved with the chunk's audio packets once per second,
 * the way ffmpeg's muxer lays out a progressive MP4.
 */
function layout(
	task: VideoTask,
	videoPath: string,
	videoSizes: number[],
	audio: { sizes: number[]; data: Uint8Array },
) {
	const segments: Segment[] = [];
	const videoRuns: Run[] = [];
	const audioRuns: Run[] = [];
	const samplesPerFrame = 48_000 / task.fps;
	let offset = 0;
	let videoFile = 0;
	let frame = 0;
	let packet = 0;
	let audioByte = 0;
	const flushAudio = (untilSample: number) => {
		const firstPacket = packet;
		const startByte = audioByte;
		while (packet < audio.sizes.length) {
			const global = (task.audio?.first ?? 0) + packet;
			if ((global - 1) * 1024 >= untilSample) break;
			audioByte += audio.sizes[packet] ?? 0;
			packet++;
		}
		if (packet > firstPacket) {
			audioRuns.push({
				first: (task.audio?.first ?? 0) + firstPacket,
				count: packet - firstPacket,
				offset,
			});
			segments.push({ bytes: audio.data.subarray(startByte, audioByte) });
			offset += audioByte - startByte;
		}
	};
	const total = videoSizes.length;
	while (frame < total) {
		const blockEnd = Math.min(total, frame + task.fps);
		let blockBytes = 0;
		for (let index = frame; index < blockEnd; index++)
			blockBytes += videoSizes[index] ?? 0;
		videoRuns.push({
			first: task.frames[0] + frame,
			count: blockEnd - frame,
			offset,
		});
		segments.push({
			file: { path: videoPath, start: videoFile, end: videoFile + blockBytes },
		});
		offset += blockBytes;
		videoFile += blockBytes;
		frame = blockEnd;
		flushAudio((task.frames[0] + frame) * samplesPerFrame);
	}
	flushAudio(Number.POSITIVE_INFINITY);
	return { segments, videoRuns, audioRuns, bytes: offset };
}

async function uploadLayout(
	task: VideoTask,
	segments: Segment[],
	bytes: number,
) {
	const parts: { partNumber: number; etag: string; size: number }[] = [];
	const { upload } = task;
	let pending: Uint8Array[] = [];
	let pendingBytes = 0;
	let nextPart = upload.firstPart;
	const inflight = new Set<Promise<void>>();
	let failure: unknown = null;
	const track = async (promise: Promise<void>) => {
		inflight.add(promise);
		// Handle both outcomes here: a bare .finally() re-rejects unhandled and
		// kills the whole worker (e.g. a hedge loser hitting NoSuchUpload after
		// the job completed). An upload can settle and leave the set before
		// anything awaits it, so its failure is kept to be thrown below.
		promise.then(
			() => inflight.delete(promise),
			(error) => {
				failure ??= error;
				inflight.delete(promise);
			},
		);
		if (inflight.size >= 4) await Promise.race(inflight);
	};
	const send = (body: Uint8Array) => {
		if (nextPart >= upload.firstPart + upload.partLimit) {
			throw new Error("chunk needs more parts than reserved");
		}
		const partNumber = nextPart++;
		return track(
			s3
				.uploadPart(upload.key, upload.uploadId, partNumber, body)
				.then((etag) => {
					parts.push({ partNumber, etag, size: body.byteLength });
				}),
		);
	};
	const take = (count: number) => {
		const out = new Uint8Array(count);
		let filled = 0;
		while (filled < count) {
			const head = pending[0];
			if (!head) break;
			const use = Math.min(head.byteLength, count - filled);
			out.set(head.subarray(0, use), filled);
			filled += use;
			if (use === head.byteLength) pending.shift();
			else pending[0] = head.subarray(use);
		}
		pendingBytes -= count;
		return out;
	};
	// The opening bytes go to the stash, which the coordinator joins to its
	// neighbours; everything after them is a part of at least 5 MiB.
	const stashSize = stashBytes(bytes);
	let stashed = false;
	const files = new Map<string, ReturnType<typeof Bun.file>>();
	for (const segment of segments) {
		let data: Uint8Array;
		if (segment.bytes) data = segment.bytes;
		else if (segment.file) {
			let file = files.get(segment.file.path);
			if (!file) {
				file = Bun.file(segment.file.path);
				files.set(segment.file.path, file);
			}
			data = new Uint8Array(
				await file.slice(segment.file.start, segment.file.end).arrayBuffer(),
			);
		} else continue;
		pending.push(data);
		pendingBytes += data.byteLength;
		if (!stashed && pendingBytes >= stashSize) {
			stashed = true;
			await track(stashS3.put(upload.stashKey, take(stashSize)));
		}
		// Always keep >= 5 MiB back so the chunk's last part is never too small.
		while (stashed && pendingBytes >= upload.partTarget + MIN_PART)
			await send(take(upload.partTarget));
	}
	if (!stashed) throw new Error("chunk ended before its stash filled");
	if (pendingBytes > 0) await send(take(pendingBytes));
	await Promise.all(inflight);
	if (failure) throw failure;
	pending = [];
	if (parts.reduce((sum, part) => sum + part.size, 0) + stashSize !== bytes) {
		throw new Error("uploaded byte count mismatch");
	}
	return {
		parts: parts.sort((a, b) => a.partNumber - b.partNumber),
		stash: { key: upload.stashKey, bytes: stashSize },
	};
}

async function runVideo(
	task: VideoTask,
	engine: Engine,
	queuedMs: number,
	nearEnd: () => void = () => {},
): Promise<VideoResult> {
	const started = performance.now();
	const cache = cacheFor(task.jobId);
	const out = join(
		cache.root,
		`v${task.chunk}-${randomUUID().slice(0, 6)}.h264`,
	);
	const payloadOut = `${out}.payload`;
	const rawHitOut = `${out}.raw`;
	const cacheKey = task.cacheKey ?? videoTaskCacheKey(task);
	const caching = cacheEnabled(process.env);
	const slot = engines.indexOf(engine);
	let fetchStats: FetchStats = { bytes: 0, requests: 0, ms: 0 };
	let stream: SegmentStream | null = null;
	let segmentsDone: Promise<number> | undefined;
	let freshResult: FreshVideoResult | null = null;
	let freshPlan: FreshVideoPlan | null = null;
	let freshMetaDraft: Record<string, unknown> | null = null;
	let engineMs = 0;
	let audioWaitMs = 0;
	let cpuBefore = 0;
	let cpuSeconds = 0;
	let threads: Record<string, number> = {};
	let renderedByThisTask = false;
	let wrotePayload = false;
	let wroteRaw = false;
	let resolution: ResolvedVideo | null = null;

	const matches = (meta: VideoCacheMeta) =>
		meta.fps === task.fps &&
		meta.frames[0] === task.frames[0] &&
		meta.frames[1] === task.frames[1] &&
		(task.audio
			? meta.audioPackets !== null &&
				meta.audioPackets[0] === task.audio.first &&
				meta.audioPackets[1] === task.audio.end
			: meta.audioPackets === null);

	const renderFresh = async () => {
		renderedByThisTask = true;
		cpuBefore = await processCpuSeconds(engine.pid);
		fetchStats = await cache.materialize(task.files);
		const audioPromise = fetchAudio(task);
		audioPromise.catch(() => {});
		const entry = {
			taskId: task.taskId,
			kind: "video" as const,
			frames: 0,
			total: task.frames[1] - task.frames[0],
			startedAt: Date.now(),
			lastProgressAt: Date.now(),
		};
		progress.set(slot, entry);
		const engineStarted = performance.now();
		const replay = task.hls
			? new SegmentStream({ ...task, hls: task.hls }, out, engineStarted)
			: null;
		stream = replay;
		engine.onEvent = replay ? (event) => replay.onEvent(event) : null;
		engine.onProgress = (frames) => {
			entry.frames = frames;
			entry.lastProgressAt = Date.now();
			const elapsed = performance.now() - engineStarted;
			const remainingMs =
				((entry.total - frames) * elapsed) / Math.max(1, frames);
			if (frames > 0 && remainingMs <= PREFETCH_LEAD_MS) nearEnd();
		};
		let result: {
			width: number;
			height: number;
			sizes: number[];
			keyframes: number[];
			extradata: string;
			bytes: number;
			timings: Record<string, number>;
		};
		try {
			const request = engine.request<{
				width: number;
				height: number;
				sizes: number[];
				keyframes: number[];
				extradata: string;
				bytes: number;
				timings: Record<string, number>;
			}>("video", {
				project: cache.root,
				fps: task.fps,
				resolution: task.resolution,
				bpp: task.bpp,
				frames: task.frames,
				threads: task.threads,
				out,
			});
			const threadsPromise: Promise<Record<string, number>> =
				process.env.RF_PROFILE_THREADS === "1"
					? sampleThreads(engine.pid, request)
					: Promise.resolve({});
			try {
				result = await request;
			} finally {
				engine.onProgress = null;
				engine.onEvent = null;
				progress.delete(slot);
			}
			nearEnd();
			if (replay) {
				segmentsDone = replay.finish(result.sizes, result.extradata);
				segmentsDone.catch(() => {});
			}
			engineMs = performance.now() - engineStarted;
			threads = await threadsPromise;
		} catch (error) {
			engine.onProgress = null;
			engine.onEvent = null;
			progress.delete(slot);
			throw error;
		}
		const waitStarted = performance.now();
		const audio = await audioPromise;
		audioWaitMs = performance.now() - waitStarted;
		const plan = layout(task, out, result.sizes, audio);
		freshPlan = plan;
		freshResult = {
			width: result.width,
			height: result.height,
			sizes: result.sizes,
			keyframes: result.keyframes,
			extradata: result.extradata,
			bytes: plan.bytes,
			timings: result.timings,
		};
		if (caching) {
			writeLayoutPayload(plan.segments, payloadOut, out);
			wrotePayload = true;
			freshMetaDraft = {
				toolVersion: cacheToolVersion(process.env),
				encoder: process.env.RF_ENCODER || "libx264",
				fps: task.fps,
				frames: task.frames,
				width: result.width,
				height: result.height,
				sizes: result.sizes,
				keyframes: result.keyframes,
				extradata: result.extradata,
				videoBytes: result.bytes,
				videoRuns: plan.videoRuns,
				audioRuns: plan.audioRuns,
				videoBlocks: layoutVideoBlocks(plan.segments),
				audioPackets: task.audio
					? ([task.audio.first, task.audio.end] as [number, number])
					: null,
			};
		}
	};

	try {
		if (caching) {
			for (;;) {
				renderedByThisTask = false;
				freshResult = null;
				freshPlan = null;
				freshMetaDraft = null;
				stream = null;
				segmentsDone = undefined;
				const outcome = await videoFlights.run(
					`video:${cacheKey}`,
					async () => {
						const local = renderCache.lookupLocal<VideoCacheMeta>(
							"video",
							cacheKey,
						);
						if (local && matches(local.meta)) {
							return {
								meta: local.meta,
								path: local.path,
								hit: true,
								source: "local" as const,
								persistent: true,
							};
						}
						const imported = await renderCache.importLocal("video", cacheKey);
						if (imported && matches(imported.meta as VideoCacheMeta)) {
							return {
								meta: imported.meta as VideoCacheMeta,
								path: imported.path,
								hit: true,
								source: "remote" as const,
								persistent: true,
							};
						}
						const locked = await renderCache.local.acquireLock(
							"video",
							cacheKey,
							renderCache.local.waitForLockMs(renderCache.env),
							() => {
								const entry = renderCache.local.lookup<VideoCacheMeta>(
									"video",
									cacheKey,
								);
								return entry !== null && matches(entry.meta);
							},
						);
						const lock: LockHandle | null = locked.owned ? locked.lock : null;
						if (!lock) {
							const again = renderCache.lookupLocal<VideoCacheMeta>(
								"video",
								cacheKey,
							);
							if (again && matches(again.meta)) {
								return {
									meta: again.meta,
									path: again.path,
									hit: true,
									source: "local" as const,
									persistent: true,
								};
							}
							const remote = await renderCache.importLocal("video", cacheKey);
							if (remote && matches(remote.meta as VideoCacheMeta)) {
								return {
									meta: remote.meta as VideoCacheMeta,
									path: remote.path,
									hit: true,
									source: "remote" as const,
									persistent: true,
								};
							}
							await renderFresh();
							return null;
						}
						try {
							const recheck = renderCache.lookupLocal<VideoCacheMeta>(
								"video",
								cacheKey,
							);
							if (recheck && matches(recheck.meta)) {
								return {
									meta: recheck.meta,
									path: recheck.path,
									hit: true,
									source: "local" as const,
									persistent: true,
								};
							}
							await renderFresh();
							try {
								const stored = await renderCache.store(
									"video",
									cacheKey,
									payloadOut,
									freshMetaDraft ?? {},
								);
								return {
									meta: stored.meta as VideoCacheMeta,
									path: stored.path,
									hit: false,
									source: "render" as const,
									persistent: true,
								};
							} catch (error) {
								console.warn(`cache store failed for ${task.taskId}: ${error}`);
								return null;
							}
						} finally {
							lock.release();
						}
					},
				);
				const value = outcome.value;
				if (value === null) {
					if (renderedByThisTask) {
						resolution = null;
						break;
					}
					continue;
				}
				if (!outcome.ran && !value.persistent) continue;
				resolution = outcome.ran
					? value
					: {
							...value,
							hit: true,
							source: value.hit ? value.source : "coalesced",
							persistent: value.persistent,
						};
				break;
			}
		} else {
			await renderFresh();
		}

		const useFresh =
			renderedByThisTask &&
			(resolution === null || resolution.source === "render");
		if (useFresh) {
			if (!freshResult || !freshPlan)
				throw new Error("fresh render did not produce a result");
			const result = freshResult as FreshVideoResult;
			const plan = freshPlan as FreshVideoPlan;
			const activeStream = stream as SegmentStream | null;
			const uploadStarted = performance.now();
			const [{ parts, stash }, segments] = await Promise.all([
				uploadLayout(task, plan.segments, plan.bytes),
				segmentsDone ?? Promise.resolve(0),
			]);
			const uploadMs = performance.now() - uploadStarted;
			cpuSeconds = (await processCpuSeconds(engine.pid)) - cpuBefore;
			const timings: TaskTimings = {
				queuedMs,
				fetch: fetchStats,
				engine: {
					...result.timings,
					...Object.fromEntries(
						Object.entries(threads).map(([name, value]) => [
							`thread:${name}`,
							value,
						]),
					),
					...(activeStream
						? {
								segments,
								firstSegmentMs: Math.round(activeStream.firstUploadedMs ?? -1),
							}
						: {}),
				},
				engineMs,
				audioWaitMs,
				uploadMs,
				totalMs: performance.now() - started,
				cpuSeconds,
			};
			return {
				taskId: task.taskId,
				worker: WORKER_ID,
				sizes: result.sizes,
				keyframes: result.keyframes,
				extradata: result.extradata,
				width: result.width,
				height: result.height,
				videoRuns: plan.videoRuns,
				audioRuns: plan.audioRuns,
				firstPart: task.upload.firstPart,
				stash,
				parts,
				bytes: plan.bytes,
				timings,
				...(caching
					? {
							cache: {
								hit: false,
								key: cacheKey,
								source: "render" as const,
							},
						}
					: {}),
			};
		}
		if (!resolution) throw new Error("cache resolution is missing");
		const meta = resolution.meta;
		const prepStarted = performance.now();
		if (task.hls) {
			const bytes = new Uint8Array(
				await Bun.file(resolution.path).arrayBuffer(),
			);
			writeRawVideoFile(bytes, meta.videoBlocks, rawHitOut);
			wroteRaw = true;
			const replay = new SegmentStream(
				{ ...task, hls: task.hls },
				rawHitOut,
				prepStarted,
			);
			replay.onEvent({ extradata: meta.extradata });
			for (let index = 0; index < meta.keyframes.length; index++) {
				const first = meta.keyframes[index] as number;
				const next =
					(meta.keyframes[index + 1] as number | undefined) ??
					meta.sizes.length;
				replay.onEvent({
					gop: { first, sizes: meta.sizes.slice(first, next) },
				});
			}
			segmentsDone = replay.finish(meta.sizes, meta.extradata);
			segmentsDone.catch(() => {});
		}
		engineMs = performance.now() - prepStarted;
		const uploadStarted = performance.now();
		const [{ parts, stash }, segments] = await Promise.all([
			uploadLayout(
				task,
				[{ file: { path: resolution.path, start: 0, end: meta.bytes } }],
				meta.bytes,
			),
			segmentsDone ?? Promise.resolve(0),
		]);
		const uploadMs = performance.now() - uploadStarted;
		const timings: TaskTimings = {
			queuedMs,
			fetch: { bytes: 0, requests: 0, ms: 0 },
			engine: { cache_hit: 1, ...(task.hls ? { segments } : {}) },
			engineMs,
			audioWaitMs: 0,
			uploadMs,
			totalMs: performance.now() - started,
			cpuSeconds: 0,
		};
		return {
			taskId: task.taskId,
			worker: WORKER_ID,
			sizes: meta.sizes,
			keyframes: meta.keyframes,
			extradata: meta.extradata,
			width: meta.width,
			height: meta.height,
			videoRuns: meta.videoRuns,
			audioRuns: meta.audioRuns,
			firstPart: task.upload.firstPart,
			stash,
			parts,
			bytes: meta.bytes,
			timings,
			cache: {
				hit: true,
				key: cacheKey,
				source: resolution.hit ? resolution.source : "coalesced",
			},
		};
	} finally {
		rmSync(out, { force: true });
		if (wrotePayload) rmSync(payloadOut, { force: true });
		if (wroteRaw) rmSync(rawHitOut, { force: true });
	}
}

async function runAudio(task: AudioTask, engine: Engine, queuedMs: number) {
	const started = performance.now();
	const cache = cacheFor(task.jobId);
	const out = join(
		cache.root,
		`a${task.section}-${randomUUID().slice(0, 6)}.aac`,
	);
	const cacheKey = task.cacheKey ?? audioTaskCacheKey(task);
	const caching = cacheEnabled(process.env);
	let fetchStats: FetchStats = { bytes: 0, requests: 0, ms: 0 };
	let freshResult: FreshAudioResult | null = null;
	let freshData: Uint8Array | null = null;
	let freshEngineMs = 0;
	let freshCpu = 0;
	let renderedByThisTask = false;
	let resolution: ResolvedAudio | null = null;

	const renderFresh = async () => {
		renderedByThisTask = true;
		const cpuBefore = await processCpuSeconds(engine.pid);
		fetchStats = await cache.materialize(task.files);
		const engineStarted = performance.now();
		const slot = engines.indexOf(engine);
		progress.set(slot, {
			taskId: task.taskId,
			kind: "audio",
			frames: 0,
			total: 0,
			startedAt: Date.now(),
			lastProgressAt: Date.now(),
		});
		const seconds = (task.range[1] - task.range[0] + task.preroll) / 48_000;
		const watchdog = setTimeout(
			() => {
				console.error(
					`${task.taskId}: audio section timed out, killing engine`,
				);
				engine.kill();
			},
			Math.max(60_000, (seconds * 1000) / 3),
		);
		let result: {
			first_packet: number;
			sizes: number[];
			extradata: string;
			timings: Record<string, number>;
		};
		try {
			result = await engine
				.request<{
					first_packet: number;
					sizes: number[];
					extradata: string;
					timings: Record<string, number>;
				}>("audio", {
					project: cache.root,
					fps: task.fps,
					section: task.range,
					preroll: task.preroll,
					out,
				})
				.finally(() => {
					clearTimeout(watchdog);
					progress.delete(slot);
				});
		} catch (error) {
			clearTimeout(watchdog);
			progress.delete(slot);
			throw error;
		}
		freshEngineMs = performance.now() - engineStarted;
		freshResult = result;
		freshData = new Uint8Array(await Bun.file(out).arrayBuffer());
		freshCpu = (await processCpuSeconds(engine.pid)) - cpuBefore;
	};

	try {
		if (caching) {
			for (;;) {
				renderedByThisTask = false;
				freshResult = null;
				freshData = null;
				const outcome = await audioFlights.run(
					`audio:${cacheKey}`,
					async () => {
						const local = renderCache.lookupLocal<AudioCacheMeta>(
							"audio",
							cacheKey,
						);
						if (local) {
							return {
								meta: local.meta,
								path: local.path,
								hit: true,
								source: "local" as const,
								persistent: true,
							};
						}
						const imported = await renderCache.importLocal("audio", cacheKey);
						if (imported) {
							return {
								meta: imported.meta as AudioCacheMeta,
								path: imported.path,
								hit: true,
								source: "remote" as const,
								persistent: true,
							};
						}
						const locked = await renderCache.local.acquireLock(
							"audio",
							cacheKey,
							renderCache.local.waitForLockMs(renderCache.env),
							() => renderCache.local.lookup("audio", cacheKey) !== null,
						);
						const lock: LockHandle | null = locked.owned ? locked.lock : null;
						if (!lock) {
							const again = renderCache.lookupLocal<AudioCacheMeta>(
								"audio",
								cacheKey,
							);
							if (again) {
								return {
									meta: again.meta,
									path: again.path,
									hit: true,
									source: "local" as const,
									persistent: true,
								};
							}
							await renderFresh();
							return null;
						}
						try {
							const recheck = renderCache.lookupLocal<AudioCacheMeta>(
								"audio",
								cacheKey,
							);
							if (recheck) {
								return {
									meta: recheck.meta,
									path: recheck.path,
									hit: true,
									source: "local" as const,
									persistent: true,
								};
							}
							await renderFresh();
							const result = freshResult;
							if (!result) throw new Error("audio render missing result");
							try {
								const stored = await renderCache.store("audio", cacheKey, out, {
									toolVersion: cacheToolVersion(process.env),
									encoder: "aac",
									firstPacket: result.first_packet,
									sizes: result.sizes,
									extradata: result.extradata,
								});
								return {
									meta: stored.meta as AudioCacheMeta,
									path: stored.path,
									hit: false,
									source: "render" as const,
									persistent: true,
								};
							} catch (error) {
								console.warn(`cache store failed for ${task.taskId}: ${error}`);
								return null;
							}
						} finally {
							lock.release();
						}
					},
				);
				const value = outcome.value;
				if (value === null) {
					if (renderedByThisTask) {
						resolution = null;
						break;
					}
					continue;
				}
				if (!outcome.ran && !value.persistent) continue;
				resolution = outcome.ran
					? value
					: {
							...value,
							hit: true,
							source: value.hit ? value.source : "coalesced",
							persistent: value.persistent,
						};
				break;
			}
		} else {
			await renderFresh();
		}

		const useFresh =
			renderedByThisTask &&
			(resolution === null || resolution.source === "render");
		let meta: AudioResultMeta;
		let data: Uint8Array;
		if (useFresh) {
			if (!freshResult || !freshData)
				throw new Error("fresh audio render produced no data");
			const result = freshResult as FreshAudioResult;
			meta = {
				taskId: task.taskId,
				worker: WORKER_ID,
				firstPacket: result.first_packet,
				sizes: result.sizes,
				extradata: result.extradata,
				timings: {
					queuedMs,
					fetch: fetchStats,
					engine: result.timings,
					engineMs: freshEngineMs,
					audioWaitMs: 0,
					uploadMs: 0,
					totalMs: performance.now() - started,
					cpuSeconds: freshCpu,
				},
				...(caching
					? {
							cache: {
								hit: false,
								key: cacheKey,
								source: "render" as const,
							},
						}
					: {}),
			};
			data = freshData;
			rmSync(out, { force: true });
		} else {
			if (!resolution) throw new Error("audio cache resolution is missing");
			const cached = resolution.meta;
			data = new Uint8Array(await Bun.file(resolution.path).arrayBuffer());
			meta = {
				taskId: task.taskId,
				worker: WORKER_ID,
				firstPacket: cached.firstPacket,
				sizes: cached.sizes,
				extradata: cached.extradata,
				timings: {
					queuedMs,
					fetch: { bytes: 0, requests: 0, ms: 0 },
					engine: { cache_hit: 1 },
					engineMs: 0,
					audioWaitMs: 0,
					uploadMs: 0,
					totalMs: performance.now() - started,
					cpuSeconds: 0,
				},
				cache: {
					hit: true,
					key: cacheKey,
					source: resolution.hit ? resolution.source : "coalesced",
				},
			};
		}
		const json = new TextEncoder().encode(JSON.stringify(meta));
		const body = new Uint8Array(4 + json.byteLength + data.byteLength);
		new DataView(body.buffer).setUint32(0, json.byteLength);
		body.set(json, 4);
		body.set(data, 4 + json.byteLength);
		for (let attempt = 0; ; attempt++) {
			try {
				const response = await fetch(
					`${COORDINATOR}/tasks/${encodeURIComponent(task.taskId)}/audio`,
					{
						method: "POST",
						headers: TOKEN ? { authorization: `Bearer ${TOKEN}` } : {},
						body,
					},
				);
				if (!response.ok) throw new Error(`audio result -> ${response.status}`);
				break;
			} catch (error) {
				if (attempt >= 5) throw error;
				await Bun.sleep(500 * 2 ** attempt);
			}
		}
	} finally {
		rmSync(out, { force: true });
	}
}

const TRANSCODE_ENCODER = process.env.RF_TRANSCODE_ENCODER ?? "h264_nvenc";

async function runTranscode(task: TranscodeTask, slot: number) {
	const dir = join(WORK_DIR, `transcode-${randomUUID()}`);
	mkdirSync(dir, { recursive: true });
	const entry = {
		taskId: task.taskId,
		kind: "transcode" as const,
		frames: 0,
		total: 0,
		startedAt: Date.now(),
		lastProgressAt: Date.now(),
	};
	progress.set(slot, entry);
	const run: TranscodeRun = { controller: new AbortController() };
	transcoders.set(slot, run);
	try {
		const output = join(dir, "output.mp4");
		const cacheKey = task.cacheKey ?? transcodeTaskCacheKey(task);
		if (cacheEnabled(process.env)) {
			const hit =
				renderCache.lookupLocal<TranscodeCacheMeta>("transcode", cacheKey) ??
				(await renderCache.importLocal("transcode", cacheKey));
			if (hit) {
				copyCachedFile(hit.path, output);
				run.controller.signal.throwIfAborted();
				return await s3.uploadFile(task.output, output, "video/mp4", {
					ifNoneMatch: true,
				});
			}
		}
		const input = await s3.presignFresh("GET", task.source, 6 * 3600);
		run.controller.signal.throwIfAborted();
		const probe = Bun.spawn(["ffprobe", ...probeArgs(input)], {
			stdout: "pipe",
			stderr: "ignore",
		});
		run.process = probe;
		const probeDecoder = new TextDecoder();
		let probed = "";
		for await (const bytes of probe.stdout) {
			probed += probeDecoder.decode(bytes, { stream: true });
			entry.lastProgressAt = Date.now();
		}
		probed += probeDecoder.decode();
		const probeExit = await probe.exited;
		const tooLarge = sourceSizeError(probed);
		if (tooLarge) throw new Error(tooLarge);
		const remux = probeExit === 0 && canRemux(probed);
		run.controller.signal.throwIfAborted();
		entry.lastProgressAt = Date.now();
		console.log(`${task.taskId}: ${remux ? "remuxing" : "transcoding"}`);
		const ffmpeg = Bun.spawn(
			[
				"ffmpeg",
				...(remux
					? remuxArgs(input, output)
					: transcodeArgs(
							input,
							output,
							task.keyframeSeconds,
							TRANSCODE_ENCODER,
						)),
			],
			{ stdout: "pipe", stderr: "pipe" },
		);
		run.process = ffmpeg;
		const stderr = new Response(ffmpeg.stderr).text();
		const decoder = new TextDecoder();
		let buffered = "";
		for await (const bytes of ffmpeg.stdout) {
			buffered += decoder.decode(bytes, { stream: true });
			const lines = buffered.split("\n");
			buffered = lines.pop() ?? "";
			for (const line of lines) {
				const seconds = encodedSeconds(line.trim());
				if (seconds !== null && seconds > entry.frames) {
					entry.frames = Math.floor(seconds);
					entry.lastProgressAt = Date.now();
				}
			}
		}
		const code = await ffmpeg.exited;
		run.controller.signal.throwIfAborted();
		if (code !== 0) {
			throw new Error(
				`ffmpeg exited ${code}: ${(await stderr).trim().slice(-500)}`,
			);
		}
		if (cacheEnabled(process.env)) {
			try {
				await renderCache.store("transcode", cacheKey, output, {
					toolVersion: cacheToolVersion(process.env),
					encoder: TRANSCODE_ENCODER,
				});
			} catch (error) {
				console.warn(`cache store failed for ${task.taskId}: ${error}`);
			}
		}
		return await s3.uploadFile(task.output, output, "video/mp4", {
			ifNoneMatch: true,
		});
	} finally {
		if (run.process?.exitCode === null) {
			run.process.kill("SIGKILL");
			await run.process.exited;
		}
		transcoders.delete(slot);
		progress.delete(slot);
		rmSync(dir, { recursive: true, force: true });
	}
}

async function poll(kinds: string[] | undefined, prefetch = false) {
	const controller = new AbortController();
	openPolls.add(controller);
	const response = await post(
		"/work",
		{
			worker: WORKER_ID,
			slots: SLOTS,
			cpus: CPUS,
			service: SERVICE,
			kinds,
			audioSlots: AUDIO_SLOTS,
			prefetch,
			draining,
		},
		controller.signal,
	).finally(() => openPolls.delete(controller));
	const body = (await response.json()) as {
		task: WorkItem | null;
		finished: string[];
	};
	dropJobs(body.finished ?? []);
	return body.task;
}

// A stray rejection must not take down every slot's task with the process.
process.on("unhandledRejection", (error) => {
	console.error(`unhandled rejection: ${error}`);
});

let draining = false;
// Slots holding a prefetched (already reserved) next task, once it is known.
const reserved = new Map<number, WorkItem | null>();
const busySince = new Map<number, number>();

function exitWhenIdle() {
	if (draining && busy.size === 0 && reserved.size === 0) {
		console.log("drained; exiting");
		process.exit(0);
	}
}

for (const signal of ["SIGTERM", "SIGINT"] as const) {
	process.on(signal, () => {
		if (draining) return;
		draining = true;
		for (const controller of openPolls) controller.abort();
		console.log(
			`${signal}: finishing ${busy.size} running task(s), taking no new work`,
		);
		exitWhenIdle();
	});
}

async function slotLoop(slot: number) {
	let engine = engines[slot] as Engine;
	const kinds = slot >= SLOTS ? ["audio"] : SLOT_KINDS;
	let next: Promise<WorkItem | null> | null = null;
	for (;;) {
		if (draining && !next) {
			exitWhenIdle();
			await Bun.sleep(1000);
			continue;
		}
		let task: WorkItem | null = null;
		try {
			task = next ? await next : await poll(kinds);
		} catch (error) {
			console.error(`poll failed: ${error}`);
			await Bun.sleep(1000);
			continue;
		} finally {
			next = null;
			reserved.delete(slot);
		}
		if (!task) continue;
		// Reserve the following task near the end of this one and start its
		// source download (queued work only; never a hedge).
		const prefetchNext = () => {
			if (next || draining || PREFETCH_LEAD_MS <= 0) return;
			reserved.set(slot, null);
			next = poll(kinds, true)
				.then((upcoming) => {
					if (upcoming) {
						reserved.set(slot, upcoming);
						if (upcoming.kind !== "transcode") {
							cacheFor(upcoming.jobId)
								.materialize(upcoming.files)
								.catch(() => {});
						}
					}
					return upcoming;
				})
				.catch(() => null);
		};
		const received = performance.now();
		busy.set(slot, task);
		busySince.set(slot, Date.now());
		try {
			if (!engine.alive) {
				engine = warm(
					new Engine(ENGINE_BIN, engine.env, `slot${slot}`, engine.nice),
					slot,
				);
				engines[slot] = engine;
			}
			if (task.kind === "transcode") {
				const size = await runTranscode(task, slot);
				await post(`/transcodes/${task.taskId.slice(3)}/done`, {
					worker: WORKER_ID,
					attempt: task.attempt,
					size,
				});
			} else if (task.kind === "video") {
				const result = await runVideo(task, engine, 0, prefetchNext);
				await post(`/tasks/${encodeURIComponent(task.taskId)}/done`, result);
				const vram = (
					result.timings.engine as unknown as { gpu_mem?: number[][] }
				).gpu_mem;
				const freeMb = vram?.[vram.length - 1]?.[2];
				if (freeMb !== undefined && freeMb > 0 && freeMb < MIN_FREE_VRAM_MB) {
					console.warn(
						`slot${slot}: ${freeMb} MiB VRAM free, recycling engine`,
					);
					engine.kill();
					engine = warm(
						new Engine(ENGINE_BIN, engine.env, `slot${slot}`),
						slot,
					);
					engines[slot] = engine;
				}
			} else {
				await runAudio(task, engine, 0);
			}
			console.log(
				`${task.taskId} done in ${Math.round(performance.now() - received)}ms`,
			);
		} catch (error) {
			console.error(`${task.taskId} failed: ${error}`);
			if (String(error).includes("gpu path degraded")) {
				// A fresh process usually recovers the CUDA/Vulkan state; if
				// it keeps happening, restart the whole app (boot.ts relaunches).
				engine.kill();
				const now = Date.now();
				degradedFailures = [
					...degradedFailures.filter((at) => now - at < 300_000),
					now,
				];
				if (degradedFailures.length >= 3) {
					console.error(
						"GPU path degraded 3 times in 5 min; restarting worker",
					);
					setTimeout(() => process.exit(75), 500);
				}
			}
			const failure = {
				worker: WORKER_ID,
				attempt: task.attempt,
				error: String(error instanceof Error ? error.message : error),
			};
			await post(
				task.kind === "transcode"
					? `/transcodes/${task.taskId.slice(3)}/fail`
					: `/tasks/${encodeURIComponent(task.taskId)}/fail`,
				failure,
			).catch(() => {});
		} finally {
			busy.delete(slot);
			busySince.delete(slot);
			exitWhenIdle();
		}
	}
}

/** Container CPU seconds and memory (cgroup v2), for per-job cost accounting. */
async function usage() {
	try {
		const stat = await Bun.file("/sys/fs/cgroup/cpu.stat").text();
		const usec = Number(stat.match(/usage_usec (\d+)/)?.[1] ?? 0);
		const memory = Number(
			(await Bun.file("/sys/fs/cgroup/memory.current").text()).trim(),
		);
		const throttledUsec = Number(stat.match(/throttled_usec (\d+)/)?.[1] ?? 0);
		const throttledPeriods = Number(stat.match(/nr_throttled (\d+)/)?.[1] ?? 0);
		return {
			cpuSeconds: usec / 1e6,
			memoryBytes: memory,
			throttledSeconds: throttledUsec / 1e6,
			throttledPeriods,
			cpuMax: (
				await Bun.file("/sys/fs/cgroup/cpu.max")
					.text()
					.catch(() => "")
			).trim(),
			load: (
				await Bun.file("/proc/loadavg")
					.text()
					.catch(() => "")
			).trim(),
			model: (
				await Bun.file("/proc/cpuinfo")
					.text()
					.catch(() => "")
			).match(/model name\s*:\s*(.*)/)?.[1],
			hostCpus: (
				(
					await Bun.file("/proc/cpuinfo")
						.text()
						.catch(() => "")
				).match(/^processor/gm) ?? []
			).length,
			// Host-wide jiffies: user nice system idle iowait irq softirq steal.
			hostStat: (
				await Bun.file("/proc/stat")
					.text()
					.catch(() => "")
			).split("\n")[0],
			at: Date.now(),
		};
	} catch {
		return null;
	}
}

function cancel(taskIds: string[]) {
	for (const [slot, task] of busy) {
		if (!taskIds.includes(task.taskId)) continue;
		console.log(`cancelling ${task.taskId}`);
		if (task.kind === "transcode") {
			stopTranscode(slot);
			continue;
		}
		// SIGKILL: a stopped or wedged engine never acts on SIGTERM and would
		// hold its slot until the watchdog gave up on it too.
		engines[slot]?.kill("SIGKILL");
	}
}

setInterval(() => {
	const now = Date.now();
	for (const [slot, entry] of progress) {
		if (entry.kind === "transcode") {
			// Decoding a long source can start slowly; a minute without any
			// output means a wedged ffmpeg.
			if (now - entry.lastProgressAt >= Math.max(STALL_MS, 60_000)) {
				console.error(`${entry.taskId}: no progress, stopping transcode`);
				entry.lastProgressAt = now;
				stopTranscode(slot);
			}
			continue;
		}
		if (entry.kind !== "video" || now - entry.lastProgressAt < STALL_MS)
			continue;
		console.error(
			`${entry.taskId}: no progress for ${now - entry.lastProgressAt} ms, killing slot${slot}`,
		);
		entry.lastProgressAt = now;
		engines[slot]?.kill("SIGKILL");
	}
}, 5_000);

setInterval(async () => {
	// Every task this worker holds, in every phase (fetch, render, upload) and
	// reserved ahead: the coordinator requeues anything a live worker stops
	// listing, and a restarted coordinator re-attaches what is listed.
	const running = [];
	for (const [slot, task] of busy) {
		const entry = progress.get(slot);
		running.push({
			taskId: task.taskId,
			attempt: task.attempt,
			phase: "running",
			frames: entry?.taskId === task.taskId ? entry.frames : 0,
			total: entry?.taskId === task.taskId ? entry.total : 0,
			elapsedMs: Date.now() - (busySince.get(slot) ?? Date.now()),
		});
	}
	for (const task of reserved.values()) {
		if (!task) continue;
		running.push({
			taskId: task.taskId,
			attempt: task.attempt,
			phase: "reserved",
			frames: 0,
			total: 0,
			elapsedMs: 0,
		});
	}
	post("/heartbeat", {
		worker: WORKER_ID,
		slots: SLOTS,
		cpus: CPUS,
		usage: await usage(),
		running,
	})
		.then(async (response) => {
			const body = (await response.json()) as {
				finished: string[];
				cancel?: string[];
			};
			cancel(body.cancel ?? []);
			dropJobs(body.finished ?? []);
		})
		.catch(() => {});
}, 3_000);

console.log(
	`render-farm worker ${WORKER_ID}: ${SLOTS} slots x ${THREADS} threads, coordinator ${COORDINATOR}`,
);
for (let slot = 0; slot < SLOTS + AUDIO_SLOTS; slot++) slotLoop(slot);
