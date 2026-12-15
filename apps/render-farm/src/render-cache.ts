import { createHash, randomUUID } from "node:crypto";
import {
	closeSync,
	copyFileSync,
	existsSync,
	fsyncSync,
	mkdirSync,
	openSync,
	readdirSync,
	readFileSync,
	readSync,
	renameSync,
	rmSync,
	statSync,
	utimesSync,
	writeFileSync,
	writeSync,
} from "node:fs";
import { dirname, join } from "node:path";
import type { FileSpec } from "./materialize";
import type { Run } from "./mp4";
import type { AudioTask, TranscodeTask, VideoTask } from "./protocol";

export type CacheKind = "video" | "audio" | "transcode";
export type CacheEnv = Record<string, string | undefined>;

export const CACHE_FORMAT_VERSION = 1;
export const CACHE_TOOL_VERSION = "cap-render-farm-cache-1";
const CACHE_NAMESPACE = "cache";
const DEFAULT_MAX_BYTES = 2 * 1024 * 1024 * 1024;
const DEFAULT_LOCK_WAIT_MS = 30_000;
const LOCK_STALE_MS = 10 * 60_000;
const SHA256 = /^[0-9a-f]{64}$/;

export function cacheToolVersion(env: CacheEnv = process.env) {
	return env.RF_CACHE_TOOL_VERSION || CACHE_TOOL_VERSION;
}

export function cacheEncoder(env: CacheEnv = process.env) {
	return env.RF_ENCODER || "libx264";
}

export function cacheTranscodeEncoder(env: CacheEnv = process.env) {
	return env.RF_TRANSCODE_ENCODER || "h264_nvenc";
}

export function cacheEnabled(env: CacheEnv = process.env) {
	return env.RF_CACHE !== "0";
}

export function cacheRemoteEnabled(env: CacheEnv = process.env) {
	return env.RF_CACHE_REMOTE === "1";
}

export function cacheMaxBytes(env: CacheEnv = process.env) {
	const value = Number(env.RF_CACHE_MAX_BYTES);
	return Number.isFinite(value) && value > 0
		? Math.floor(value)
		: DEFAULT_MAX_BYTES;
}

export function cacheRemoteMaxBytes(env: CacheEnv = process.env) {
	const value = Number(env.RF_CACHE_REMOTE_MAX_BYTES);
	return Number.isFinite(value) && value > 0 ? Math.floor(value) : undefined;
}

export function cacheRootDir(
	env: CacheEnv = process.env,
	fallback = "/tmp/rf-cache",
) {
	return env.RF_CACHE_DIR || fallback;
}

function lockWaitMs(env: CacheEnv) {
	const value = Number(env.RF_CACHE_LOCK_WAIT_MS);
	return Number.isFinite(value) && value >= 0
		? Math.floor(value)
		: DEFAULT_LOCK_WAIT_MS;
}

export function sha256Hex(data: string | Uint8Array) {
	return createHash("sha256").update(data).digest("hex");
}

export function canonicalJson(value: unknown): string {
	if (value === null || typeof value !== "object") {
		if (typeof value === "number" && !Number.isFinite(value)) {
			throw new Error("cannot canonicalize a non-finite number");
		}
		return JSON.stringify(value);
	}
	if (Array.isArray(value)) {
		return `[${value.map((entry) => canonicalJson(entry)).join(",")}]`;
	}
	const entries = Object.entries(value as Record<string, unknown>)
		.filter(([, entry]) => entry !== undefined)
		.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
	return `{${entries
		.map(([key, entry]) => `${JSON.stringify(key)}:${canonicalJson(entry)}`)
		.join(",")}}`;
}

export type NormalizedSource = {
	path: string;
	key: string;
	size: number;
	ranges: [number, number][];
	etag: string | null;
};

export function normalizeRanges(
	spec: Pick<FileSpec, "size" | "ranges">,
): [number, number][] {
	const clamp = (value: number) =>
		Math.max(0, Math.min(spec.size, Math.trunc(value)));
	const ranges: [number, number][] =
		spec.ranges === "all"
			? [[0, spec.size]]
			: spec.ranges
					.map(([start, end]): [number, number] => [clamp(start), clamp(end)])
					.filter(([start, end]) => end > start);
	ranges.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
	const merged: [number, number][] = [];
	for (const [start, end] of ranges) {
		const last = merged[merged.length - 1];
		if (last && start <= last[1]) last[1] = Math.max(last[1], end);
		else merged.push([start, end]);
	}
	return merged;
}

export function normalizeSources(
	files: readonly FileSpec[],
): NormalizedSource[] {
	return files
		.map((file) => ({
			path: file.path,
			key: file.key,
			size: file.size,
			ranges: normalizeRanges(file),
			etag: file.etag ?? null,
		}))
		.sort(
			(a, b) =>
				(a.path < b.path ? -1 : a.path > b.path ? 1 : 0) ||
				(a.key < b.key ? -1 : a.key > b.key ? 1 : 0) ||
				a.size - b.size,
		);
}

export type VideoAudioKeyInput = {
	first: number;
	end: number;
	fps: number;
	files: FileSpec[];
	toolVersion?: string;
	encoder?: string;
};

export type VideoKeyInput = {
	fps: number;
	resolution: [number, number];
	bpp: number;
	frames: [number, number];
	threads: number;
	files: FileSpec[];
	audio?: VideoAudioKeyInput | null;
	toolVersion?: string;
	encoder?: string;
};

export function videoCacheKey(
	input: VideoKeyInput,
	env: CacheEnv = process.env,
) {
	const audio = input.audio;
	return sha256Hex(
		canonicalJson({
			formatVersion: CACHE_FORMAT_VERSION,
			kind: "video",
			toolVersion: input.toolVersion ?? cacheToolVersion(env),
			encoder: input.encoder ?? cacheEncoder(env),
			fps: input.fps,
			resolution: input.resolution,
			bpp: input.bpp,
			frames: input.frames,
			threads: input.threads,
			sources: normalizeSources(input.files),
			audio: audio
				? {
						first: audio.first,
						end: audio.end,
						fps: audio.fps,
						toolVersion:
							audio.toolVersion ?? input.toolVersion ?? cacheToolVersion(env),
						encoder: audio.encoder ?? "aac",
						sources: normalizeSources(audio.files),
					}
				: null,
		}),
	);
}

export function videoTaskCacheKey(
	task: VideoTask,
	env: CacheEnv = process.env,
) {
	return videoCacheKey(
		{
			fps: task.fps,
			resolution: task.resolution,
			bpp: task.bpp,
			frames: task.frames,
			threads: task.threads,
			files: task.files,
			audio: task.audio
				? {
						first: task.audio.first,
						end: task.audio.end,
						fps: task.fps,
						files: task.files,
					}
				: null,
		},
		env,
	);
}

export type AudioKeyInput = {
	fps: number;
	section: [number, number];
	preroll: number;
	files: FileSpec[];
	toolVersion?: string;
	encoder?: string;
};

export function audioCacheKey(
	input: AudioKeyInput,
	env: CacheEnv = process.env,
) {
	return sha256Hex(
		canonicalJson({
			formatVersion: CACHE_FORMAT_VERSION,
			kind: "audio",
			toolVersion: input.toolVersion ?? cacheToolVersion(env),
			encoder: input.encoder ?? "aac",
			fps: input.fps,
			section: input.section,
			preroll: input.preroll,
			sources: normalizeSources(input.files),
		}),
	);
}

export function audioTaskCacheKey(
	task: AudioTask,
	env: CacheEnv = process.env,
) {
	return audioCacheKey(
		{
			fps: task.fps,
			section: task.range,
			preroll: task.preroll,
			files: task.files,
		},
		env,
	);
}

export type TranscodeKeyInput = {
	source: string;
	sourceSize?: number;
	keyframeSeconds: number;
	toolVersion?: string;
	encoder?: string;
};

export function transcodeCacheKey(
	input: TranscodeKeyInput,
	env: CacheEnv = process.env,
) {
	return sha256Hex(
		canonicalJson({
			formatVersion: CACHE_FORMAT_VERSION,
			kind: "transcode",
			toolVersion: input.toolVersion ?? cacheToolVersion(env),
			encoder: input.encoder ?? cacheTranscodeEncoder(env),
			source: input.source,
			sourceSize: input.sourceSize ?? null,
			keyframeSeconds: input.keyframeSeconds,
		}),
	);
}

export function transcodeTaskCacheKey(
	task: TranscodeTask,
	env: CacheEnv = process.env,
) {
	return transcodeCacheKey(
		{
			source: task.source,
			sourceSize: task.sourceSize,
			keyframeSeconds: task.keyframeSeconds,
		},
		env,
	);
}

export type VideoBlock = {
	rawStart: number;
	rawEnd: number;
	payloadOffset: number;
};

export type VideoCacheMeta = {
	kind: "video";
	formatVersion: number;
	key: string;
	toolVersion: string;
	encoder: string;
	createdAt: number;
	fps: number;
	frames: [number, number];
	width: number;
	height: number;
	sizes: number[];
	keyframes: number[];
	extradata: string;
	videoBytes: number;
	bytes: number;
	sha256: string;
	videoRuns: Run[];
	audioRuns: Run[];
	videoBlocks: VideoBlock[];
	audioPackets: [number, number] | null;
};

export type AudioCacheMeta = {
	kind: "audio";
	formatVersion: number;
	key: string;
	toolVersion: string;
	encoder: string;
	createdAt: number;
	bytes: number;
	sha256: string;
	firstPacket: number;
	sizes: number[];
	extradata: string;
};

export type TranscodeCacheMeta = {
	kind: "transcode";
	formatVersion: number;
	key: string;
	toolVersion: string;
	encoder: string;
	createdAt: number;
	bytes: number;
	sha256: string;
};

export type CacheMeta = VideoCacheMeta | AudioCacheMeta | TranscodeCacheMeta;

export type CacheLookup<T extends CacheMeta = CacheMeta> = {
	meta: T;
	path: string;
};

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isNonNegativeInteger(value: unknown): value is number {
	return typeof value === "number" && Number.isInteger(value) && value >= 0;
}

function isPositiveInteger(value: unknown): value is number {
	return typeof value === "number" && Number.isInteger(value) && value > 0;
}

function isNumberArray(value: unknown): value is number[] {
	return (
		Array.isArray(value) &&
		value.every((entry) => typeof entry === "number" && Number.isFinite(entry))
	);
}

function isRunArray(value: unknown): value is Run[] {
	return (
		Array.isArray(value) &&
		value.every(
			(entry) =>
				isRecord(entry) &&
				isNonNegativeInteger(entry.first) &&
				isNonNegativeInteger(entry.count) &&
				isNonNegativeInteger(entry.offset),
		)
	);
}

function baseMeta(
	value: unknown,
	kind: CacheKind,
	key: string,
): Record<string, unknown> | null {
	if (!isRecord(value)) return null;
	if (
		value.kind !== kind ||
		value.formatVersion !== CACHE_FORMAT_VERSION ||
		value.key !== key ||
		typeof value.toolVersion !== "string" ||
		typeof value.encoder !== "string" ||
		typeof value.createdAt !== "number" ||
		!isPositiveInteger(value.bytes) ||
		typeof value.sha256 !== "string" ||
		!SHA256.test(value.sha256)
	) {
		return null;
	}
	return value;
}

export function validateVideoMeta(
	value: unknown,
	key: string,
): VideoCacheMeta | null {
	const meta = baseMeta(value, "video", key);
	if (!meta) return null;
	const {
		fps,
		frames,
		width,
		height,
		sizes,
		keyframes,
		extradata,
		videoBytes,
		videoRuns,
		audioRuns,
		videoBlocks,
		audioPackets,
		bytes,
	} = meta;
	if (
		typeof fps !== "number" ||
		!(fps > 0) ||
		!Array.isArray(frames) ||
		frames.length !== 2 ||
		!isNonNegativeInteger(frames[0]) ||
		!isNonNegativeInteger(frames[1]) ||
		frames[1] <= frames[0]
	) {
		return null;
	}
	const frameStart = frames[0] as number;
	const frameCount = (frames[1] as number) - frameStart;
	if (
		!isPositiveInteger(width) ||
		!isPositiveInteger(height) ||
		!isNumberArray(sizes) ||
		sizes.length !== frameCount ||
		!sizes.every((size) => Number.isInteger(size) && size > 0) ||
		!isNumberArray(keyframes) ||
		keyframes.length === 0 ||
		!keyframes.every(isNonNegativeInteger) ||
		keyframes[0] !== 0 ||
		typeof extradata !== "string" ||
		!isNonNegativeInteger(videoBytes) ||
		!isRunArray(videoRuns) ||
		!isRunArray(audioRuns) ||
		!Array.isArray(videoBlocks) ||
		videoBlocks.length === 0 ||
		typeof bytes !== "number" ||
		bytes <= 0 ||
		bytes < videoBytes
	) {
		return null;
	}
	let total = 0;
	for (const size of sizes) total += size;
	if (total !== videoBytes) return null;
	let raw = 0;
	for (const block of videoBlocks) {
		if (
			!isRecord(block) ||
			!isNonNegativeInteger(block.rawStart) ||
			!isNonNegativeInteger(block.rawEnd) ||
			!isNonNegativeInteger(block.payloadOffset) ||
			block.rawStart !== raw ||
			block.rawEnd <= block.rawStart ||
			block.payloadOffset + (block.rawEnd - block.rawStart) > bytes
		) {
			return null;
		}
		raw = block.rawEnd;
	}
	if (raw !== videoBytes) return null;
	if (audioPackets !== null && audioPackets !== undefined) {
		if (
			!Array.isArray(audioPackets) ||
			audioPackets.length !== 2 ||
			!isNonNegativeInteger(audioPackets[0]) ||
			!isNonNegativeInteger(audioPackets[1])
		) {
			return null;
		}
		if ((audioPackets[1] as number) < (audioPackets[0] as number)) {
			return null;
		}
	}
	return meta as unknown as VideoCacheMeta;
}

export function validateAudioMeta(
	value: unknown,
	key: string,
): AudioCacheMeta | null {
	const meta = baseMeta(value, "audio", key);
	if (!meta) return null;
	const { firstPacket, sizes, extradata, bytes } = meta;
	if (
		!isNonNegativeInteger(firstPacket) ||
		!isNumberArray(sizes) ||
		sizes.length === 0 ||
		!sizes.every((size) => Number.isInteger(size) && size > 0) ||
		typeof extradata !== "string" ||
		typeof bytes !== "number"
	) {
		return null;
	}
	let total = 0;
	for (const size of sizes) total += size;
	if (total !== bytes) return null;
	return meta as unknown as AudioCacheMeta;
}

export function validateTranscodeMeta(
	value: unknown,
	key: string,
): TranscodeCacheMeta | null {
	const meta = baseMeta(value, "transcode", key);
	if (!meta) return null;
	return meta as unknown as TranscodeCacheMeta;
}

export function validateMeta(
	kind: CacheKind,
	value: unknown,
	key: string,
): CacheMeta | null {
	if (kind === "video") return validateVideoMeta(value, key);
	if (kind === "audio") return validateAudioMeta(value, key);
	return validateTranscodeMeta(value, key);
}

export function layoutVideoBlocks(
	segments: readonly {
		file?: { path: string; start: number; end: number };
		bytes?: Uint8Array;
	}[],
): VideoBlock[] {
	const blocks: VideoBlock[] = [];
	let payloadOffset = 0;
	for (const segment of segments) {
		if (segment.file) {
			const length = segment.file.end - segment.file.start;
			if (length <= 0) continue;
			blocks.push({
				rawStart: segment.file.start,
				rawEnd: segment.file.end,
				payloadOffset,
			});
			payloadOffset += length;
		} else if (segment.bytes) {
			payloadOffset += segment.bytes.byteLength;
		}
	}
	return blocks;
}

export function sliceRawVideo(
	payload: Uint8Array,
	blocks: readonly VideoBlock[],
	start: number,
	end: number,
): Uint8Array {
	if (end <= start) return new Uint8Array();
	const out = new Uint8Array(end - start);
	let filled = 0;
	for (const block of blocks) {
		const from = Math.max(start, block.rawStart);
		const to = Math.min(end, block.rawEnd);
		if (to <= from) continue;
		const offset = block.payloadOffset + (from - block.rawStart);
		const length = to - from;
		out.set(payload.subarray(offset, offset + length), from - start);
		filled += length;
	}
	if (filled !== end - start) {
		throw new Error(`cached video blocks cover ${filled}/${end - start} bytes`);
	}
	return out;
}

export function writeRawVideoFile(
	payload: Uint8Array,
	blocks: readonly VideoBlock[],
	destination: string,
) {
	const total = blocks.reduce((max, block) => Math.max(max, block.rawEnd), 0);
	const bytes = sliceRawVideo(payload, blocks, 0, total);
	writeFileSync(destination, bytes);
}

export function copyCachedFile(source: string, destination: string) {
	mkdirSync(dirname(destination), { recursive: true });
	copyFileSync(source, destination);
}

export function writeLayoutPayload(
	segments: readonly {
		file?: { path: string; start: number; end: number };
		bytes?: Uint8Array;
	}[],
	destination: string,
	videoPath: string,
) {
	const output = openSync(destination, "w", 0o600);
	const input = openSync(videoPath, "r");
	try {
		const buffer = Buffer.allocUnsafe(1 << 20);
		for (const segment of segments) {
			if (segment.bytes) {
				writeAll(output, segment.bytes);
			} else if (segment.file) {
				let position = segment.file.start;
				while (position < segment.file.end) {
					const length = Math.min(buffer.length, segment.file.end - position);
					const read = readSync(input, buffer, 0, length, position);
					if (read <= 0) {
						throw new Error("short read building a cached chunk payload");
					}
					writeAll(output, buffer.subarray(0, read));
					position += read;
				}
			}
		}
		fsyncSync(output);
	} finally {
		closeSync(output);
		closeSync(input);
	}
}

function extensionFor(kind: CacheKind) {
	return kind === "video" ? "h264" : kind === "audio" ? "aac" : "mp4";
}

export function cacheObjectPrefix(kind: CacheKind, key: string) {
	return `${CACHE_NAMESPACE}/v${CACHE_FORMAT_VERSION}/${kind}/${key}`;
}

export function cacheMetaKey(kind: CacheKind, key: string) {
	return `${cacheObjectPrefix(kind, key)}/meta.json`;
}

export function cachePayloadKey(kind: CacheKind, key: string) {
	return `${cacheObjectPrefix(kind, key)}/payload.${extensionFor(kind)}`;
}

function contentTypeFor(kind: CacheKind) {
	return kind === "audio"
		? "audio/aac"
		: kind === "transcode"
			? "video/mp4"
			: "application/octet-stream";
}

function hashFile(path: string): { sha256: string; bytes: number } {
	const fd = openSync(path, "r");
	try {
		const hash = createHash("sha256");
		const buffer = Buffer.allocUnsafe(1 << 20);
		let bytes = 0;
		for (;;) {
			const read = readSync(fd, buffer, 0, buffer.length, null);
			if (read <= 0) break;
			hash.update(buffer.subarray(0, read));
			bytes += read;
		}
		return { sha256: hash.digest("hex"), bytes };
	} finally {
		closeSync(fd);
	}
}

function writeAll(fd: number, bytes: Uint8Array) {
	let written = 0;
	while (written < bytes.byteLength) {
		written += writeSync(fd, bytes, written, bytes.byteLength - written, null);
	}
}

function copyFileHashing(
	source: string,
	destination: string,
): { sha256: string; bytes: number } {
	const input = openSync(source, "r");
	let output: number | null = openSync(destination, "w", 0o600);
	try {
		const hash = createHash("sha256");
		const buffer = Buffer.allocUnsafe(1 << 20);
		let bytes = 0;
		for (;;) {
			const read = readSync(input, buffer, 0, buffer.length, null);
			if (read <= 0) break;
			hash.update(buffer.subarray(0, read));
			writeAll(output, buffer.subarray(0, read));
			bytes += read;
		}
		fsyncSync(output);
		closeSync(output);
		output = null;
		return { sha256: hash.digest("hex"), bytes };
	} finally {
		closeSync(input);
		if (output !== null) closeSync(output);
	}
}

function atomicWrite(path: string, body: Uint8Array | string) {
	mkdirSync(dirname(path), { recursive: true });
	const temporary = `${path}.tmp-${process.pid}-${randomUUID()}`;
	const bytes = typeof body === "string" ? Buffer.from(body) : body;
	try {
		const fd = openSync(temporary, "w", 0o600);
		try {
			writeAll(fd, bytes);
			fsyncSync(fd);
		} finally {
			closeSync(fd);
		}
		renameSync(temporary, path);
	} catch (error) {
		rmSync(temporary, { force: true });
		throw error;
	}
}

function touch(...paths: string[]) {
	const time = new Date();
	for (const path of paths) {
		try {
			utimesSync(path, time, time);
		} catch {}
	}
}

export class KeyedSingleFlight<T> {
	private pending = new Map<string, Promise<T>>();

	get size() {
		return this.pending.size;
	}

	async run(
		key: string,
		build: () => Promise<T>,
	): Promise<{ value: T; ran: boolean }> {
		for (;;) {
			const existing = this.pending.get(key);
			if (existing) {
				try {
					return { value: await existing, ran: false };
				} catch {
					continue;
				}
			}
			const promise = build();
			this.pending.set(key, promise);
			try {
				return { value: await promise, ran: true };
			} finally {
				if (this.pending.get(key) === promise) this.pending.delete(key);
			}
		}
	}
}

export type LockHandle = { release: () => void };

function lockIsStale(path: string) {
	try {
		const stat = statSync(path);
		if (Date.now() - stat.mtimeMs > LOCK_STALE_MS) return true;
		const text = readFileSync(path, "utf8");
		const pid = Number(text.split(":")[0]);
		if (!Number.isInteger(pid) || pid <= 0 || pid === process.pid) {
			return !Number.isInteger(pid) || pid <= 0;
		}
		try {
			process.kill(pid, 0);
			return false;
		} catch {
			return true;
		}
	} catch {
		return false;
	}
}

export type CacheStats = { entries: number; bytes: number };

export class LocalRenderCache {
	constructor(
		readonly root: string,
		readonly maxBytes: number = DEFAULT_MAX_BYTES,
	) {}

	private entryDir(kind: CacheKind, key: string) {
		return join(this.root, `v${CACHE_FORMAT_VERSION}`, kind, key);
	}

	metaPath(kind: CacheKind, key: string) {
		return join(this.entryDir(kind, key), "meta.json");
	}

	payloadPath(kind: CacheKind, key: string) {
		return join(this.entryDir(kind, key), `payload.${extensionFor(kind)}`);
	}

	private locksDir() {
		return join(this.root, "locks");
	}

	lookup<T extends CacheMeta = CacheMeta>(
		kind: CacheKind,
		key: string,
	): CacheLookup<T> | null {
		const metaPath = this.metaPath(kind, key);
		let parsed: unknown;
		try {
			parsed = JSON.parse(readFileSync(metaPath, "utf8"));
		} catch {
			return null;
		}
		const meta = validateMeta(kind, parsed, key) as T | null;
		if (!meta) {
			this.remove(kind, key);
			return null;
		}
		const path = this.payloadPath(kind, key);
		let size: number;
		try {
			size = statSync(path).size;
		} catch {
			this.remove(kind, key);
			return null;
		}
		if (size !== meta.bytes) {
			this.remove(kind, key);
			return null;
		}
		let digest: string;
		try {
			digest = hashFile(path).sha256;
		} catch {
			this.remove(kind, key);
			return null;
		}
		if (digest !== meta.sha256) {
			this.remove(kind, key);
			return null;
		}
		touch(path, metaPath);
		return { meta, path };
	}

	put(
		kind: CacheKind,
		key: string,
		sourcePath: string,
		draft: Record<string, unknown>,
	): CacheLookup {
		const directory = this.entryDir(kind, key);
		mkdirSync(directory, { recursive: true });
		const temporary = join(directory, `.tmp-${process.pid}-${randomUUID()}`);
		try {
			const copied = copyFileHashing(sourcePath, temporary);
			if (typeof draft.bytes === "number" && draft.bytes !== copied.bytes) {
				throw new Error("cache payload size disagreement");
			}
			const meta = validateMeta(
				kind,
				{
					...draft,
					kind,
					formatVersion: CACHE_FORMAT_VERSION,
					key,
					sha256: copied.sha256,
					bytes: copied.bytes,
					createdAt:
						typeof draft.createdAt === "number" ? draft.createdAt : Date.now(),
				},
				key,
			);
			if (!meta) throw new Error("refusing to store an invalid cache entry");
			const payload = this.payloadPath(kind, key);
			renameSync(temporary, payload);
			atomicWrite(this.metaPath(kind, key), JSON.stringify(meta));
			touch(payload, this.metaPath(kind, key));
			this.evict();
			if (!existsSync(payload) || !existsSync(this.metaPath(kind, key))) {
				throw new Error("cache entry does not fit within the size cap");
			}
			return { meta, path: payload };
		} catch (error) {
			rmSync(temporary, { force: true });
			throw error;
		}
	}

	putBytes(
		kind: CacheKind,
		key: string,
		bytes: Uint8Array,
		metaInput: unknown,
	): CacheLookup {
		const meta = validateMeta(kind, metaInput, key);
		if (!meta) throw new Error("refusing to store an invalid cache entry");
		if (bytes.byteLength !== meta.bytes) {
			throw new Error("cache payload size mismatch");
		}
		if (sha256Hex(bytes) !== meta.sha256) {
			throw new Error("cache payload checksum mismatch");
		}
		const directory = this.entryDir(kind, key);
		mkdirSync(directory, { recursive: true });
		const payload = this.payloadPath(kind, key);
		const temporary = join(directory, `.tmp-${process.pid}-${randomUUID()}`);
		try {
			const fd = openSync(temporary, "w", 0o600);
			try {
				writeAll(fd, bytes);
				fsyncSync(fd);
			} finally {
				closeSync(fd);
			}
			renameSync(temporary, payload);
			atomicWrite(this.metaPath(kind, key), JSON.stringify(meta));
			touch(payload, this.metaPath(kind, key));
			this.evict();
			if (!existsSync(payload) || !existsSync(this.metaPath(kind, key))) {
				throw new Error("cache entry does not fit within the size cap");
			}
			return { meta, path: payload };
		} catch (error) {
			rmSync(temporary, { force: true });
			throw error;
		}
	}

	remove(kind: CacheKind, key: string) {
		rmSync(this.entryDir(kind, key), { recursive: true, force: true });
	}

	clear() {
		rmSync(this.root, { recursive: true, force: true });
	}

	evict(maxBytes: number = this.maxBytes) {
		const limit = Math.max(0, maxBytes);
		const entries: {
			kind: CacheKind;
			key: string;
			bytes: number;
			mtime: number;
		}[] = [];
		const versionDir = join(this.root, `v${CACHE_FORMAT_VERSION}`);
		if (existsSync(versionDir)) {
			for (const kind of ["video", "audio", "transcode"] as const) {
				const kindDir = join(versionDir, kind);
				if (!existsSync(kindDir)) continue;
				for (const key of readdirSync(kindDir)) {
					if (key.startsWith(".")) continue;
					const dir = join(kindDir, key);
					try {
						const stat = statSync(dir);
						if (!stat.isDirectory()) continue;
						const payload = this.payloadPath(kind, key);
						const payloadStat = statSync(payload);
						entries.push({
							kind,
							key,
							bytes: payloadStat.size,
							mtime: payloadStat.mtimeMs,
						});
					} catch {
						rmSync(dir, { recursive: true, force: true });
					}
				}
			}
		}
		const total = entries.reduce((sum, entry) => sum + entry.bytes, 0);
		let removed = 0;
		let bytes = total;
		if (total > limit) {
			entries.sort((a, b) => a.mtime - b.mtime);
			for (const entry of entries) {
				if (bytes <= limit) break;
				this.remove(entry.kind, entry.key);
				bytes -= entry.bytes;
				removed++;
			}
		}
		this.gc();
		return { removed, bytes, total };
	}

	gc() {
		const locks = this.locksDir();
		if (existsSync(locks)) {
			for (const name of readdirSync(locks)) {
				const path = join(locks, name);
				if (name.endsWith(".lock") && lockIsStale(path)) {
					rmSync(path, { force: true });
				}
			}
		}
		const versionDir = join(this.root, `v${CACHE_FORMAT_VERSION}`);
		if (!existsSync(versionDir)) return;
		for (const kind of ["video", "audio", "transcode"] as const) {
			const kindDir = join(versionDir, kind);
			if (!existsSync(kindDir)) continue;
			for (const key of readdirSync(kindDir)) {
				if (key.startsWith(".")) {
					rmSync(join(kindDir, key), { force: true });
					continue;
				}
				const dir = join(kindDir, key);
				const metaPath = join(dir, "meta.json");
				if (!existsSync(metaPath)) {
					rmSync(dir, { recursive: true, force: true });
					continue;
				}
				try {
					const parsed: unknown = JSON.parse(readFileSync(metaPath, "utf8"));
					const meta = validateMeta(kind, parsed, key);
					if (
						!meta ||
						statSync(join(dir, `payload.${extensionFor(kind)}`)).size !==
							meta.bytes
					) {
						rmSync(dir, { recursive: true, force: true });
					}
				} catch {
					rmSync(dir, { recursive: true, force: true });
				}
			}
		}
	}

	stats(): CacheStats {
		let entries = 0;
		let bytes = 0;
		const versionDir = join(this.root, `v${CACHE_FORMAT_VERSION}`);
		if (!existsSync(versionDir)) return { entries, bytes };
		for (const kind of ["video", "audio", "transcode"] as const) {
			const kindDir = join(versionDir, kind);
			if (!existsSync(kindDir)) continue;
			for (const key of readdirSync(kindDir)) {
				try {
					const payload = this.payloadPath(kind, key);
					bytes += statSync(payload).size;
					if (existsSync(this.metaPath(kind, key))) entries++;
				} catch {}
			}
		}
		return { entries, bytes };
	}

	tryLock(kind: CacheKind, key: string): LockHandle | null {
		const dir = this.locksDir();
		mkdirSync(dir, { recursive: true });
		const path = join(dir, `${kind}-${key}.lock`);
		for (let attempt = 0; attempt < 2; attempt++) {
			try {
				const fd = openSync(path, "wx", 0o600);
				try {
					writeAll(fd, Buffer.from(`${process.pid}:${Date.now()}`));
				} finally {
					closeSync(fd);
				}
				let released = false;
				return {
					release: () => {
						if (released) return;
						released = true;
						rmSync(path, { force: true });
					},
				};
			} catch (error) {
				if (
					!(error instanceof Error) ||
					!("code" in error) ||
					(error as { code?: unknown }).code !== "EEXIST"
				) {
					return null;
				}
				if (attempt === 0 && lockIsStale(path)) {
					rmSync(path, { force: true });
					continue;
				}
				return null;
			}
		}
		return null;
	}

	async acquireLock(
		kind: CacheKind,
		key: string,
		waitMs: number = DEFAULT_LOCK_WAIT_MS,
		entryReady: () => boolean = () => this.lookup(kind, key) !== null,
	): Promise<
		{ owned: true; lock: LockHandle } | { owned: false; ready: boolean }
	> {
		const deadline = Date.now() + Math.max(0, waitMs);
		for (;;) {
			const lock = this.tryLock(kind, key);
			if (lock) return { owned: true, lock };
			if (entryReady()) return { owned: false, ready: true };
			if (Date.now() >= deadline) return { owned: false, ready: false };
			await new Promise((resolvePromise) =>
				setTimeout(resolvePromise, 25 + Math.floor(Math.random() * 25)),
			);
		}
	}

	waitForLockMs(env: CacheEnv = process.env) {
		return lockWaitMs(env);
	}
}

export type CacheObjectStore = {
	head(key: string): Promise<{ size: number } | null>;
	get(key: string): Promise<Uint8Array>;
	put(
		key: string,
		body: Uint8Array | string,
		contentType?: string,
	): Promise<void>;
	delete(key: string): Promise<void>;
	list(prefix?: string): Promise<{ key: string; modifiedAt: number }[]>;
};

export type RemoteLookup<T extends CacheMeta = CacheMeta> = {
	meta: T;
	payloadKey: string;
};

export class RenderCache {
	readonly local: LocalRenderCache;
	readonly env: CacheEnv;
	readonly remote?: CacheObjectStore;

	constructor(options: {
		root: string;
		env?: CacheEnv;
		remote?: CacheObjectStore;
		maxBytes?: number;
	}) {
		this.env = options.env ?? process.env;
		this.remote = options.remote;
		this.local = new LocalRenderCache(
			options.root,
			options.maxBytes ?? cacheMaxBytes(this.env),
		);
	}

	get enabled() {
		return cacheEnabled(this.env);
	}

	get remoteEnabled() {
		return cacheRemoteEnabled(this.env) && this.remote !== undefined;
	}

	lookupLocal<T extends CacheMeta = CacheMeta>(
		kind: CacheKind,
		key: string,
	): CacheLookup<T> | null {
		if (!this.enabled) return null;
		return this.local.lookup<T>(kind, key);
	}

	async lookupRemote<T extends CacheMeta = CacheMeta>(
		kind: CacheKind,
		key: string,
	): Promise<RemoteLookup<T> | null> {
		if (!this.remoteEnabled || !this.remote) return null;
		const remote = this.remote;
		try {
			const metaBytes = await remote.get(cacheMetaKey(kind, key));
			const meta = validateMeta(
				kind,
				JSON.parse(new TextDecoder().decode(metaBytes)),
				key,
			) as T | null;
			if (!meta) {
				await this.invalidateRemote(kind, key);
				return null;
			}
			const payloadKey = cachePayloadKey(kind, key);
			const head = await remote.head(payloadKey);
			if (!head || head.size !== meta.bytes) {
				await this.invalidateRemote(kind, key);
				return null;
			}
			return { meta, payloadKey };
		} catch {
			return null;
		}
	}

	async invalidateRemote(kind: CacheKind, key: string) {
		if (!this.remote) return;
		for (const objectKey of [
			cachePayloadKey(kind, key),
			cacheMetaKey(kind, key),
		]) {
			try {
				await this.remote.delete(objectKey);
			} catch {}
		}
		this.local.remove(kind, key);
	}

	async store(
		kind: CacheKind,
		key: string,
		sourcePath: string,
		draft: Record<string, unknown>,
	): Promise<CacheLookup> {
		const stored = this.local.put(kind, key, sourcePath, draft);
		const remote = this.remote;
		if (this.remoteEnabled && remote) {
			try {
				const bytes = readFileSync(stored.path);
				await remote.put(
					cachePayloadKey(kind, key),
					bytes,
					contentTypeFor(kind),
				);
				await remote.put(
					cacheMetaKey(kind, key),
					JSON.stringify(stored.meta),
					"application/json",
				);
				const remoteLimit = cacheRemoteMaxBytes(this.env);
				if (remoteLimit !== undefined) {
					await this.evictRemote(remoteLimit).catch(() => {});
				}
			} catch {}
		}
		return stored;
	}

	async fetchPayload(
		kind: CacheKind,
		key: string,
	): Promise<{ meta: CacheMeta; bytes: Uint8Array; path?: string } | null> {
		if (!this.enabled) return null;
		const local = this.local.lookup(kind, key);
		if (local) {
			return {
				meta: local.meta,
				bytes: new Uint8Array(readFileSync(local.path)),
				path: local.path,
			};
		}
		if (!this.remoteEnabled || !this.remote) return null;
		const remote = this.remote;
		const found = await this.lookupRemote(kind, key);
		if (!found) return null;
		try {
			const bytes = await remote.get(found.payloadKey);
			if (
				bytes.byteLength !== found.meta.bytes ||
				sha256Hex(bytes) !== found.meta.sha256
			) {
				await this.invalidateRemote(kind, key);
				return null;
			}
			try {
				const stored = this.local.putBytes(kind, key, bytes, found.meta);
				return { meta: stored.meta, bytes, path: stored.path };
			} catch {
				return { meta: found.meta, bytes };
			}
		} catch {
			return null;
		}
	}

	async importLocal(
		kind: CacheKind,
		key: string,
	): Promise<{ meta: CacheMeta; path: string } | null> {
		if (!this.enabled) return null;
		const local = this.local.lookup(kind, key);
		if (local) return local;
		if (!this.remoteEnabled || !this.remote) return null;
		const found = await this.lookupRemote(kind, key);
		if (!found) return null;
		try {
			const bytes = await this.remote.get(found.payloadKey);
			if (
				bytes.byteLength !== found.meta.bytes ||
				sha256Hex(bytes) !== found.meta.sha256
			) {
				await this.invalidateRemote(kind, key);
				return null;
			}
			const stored = this.local.putBytes(kind, key, bytes, found.meta);
			return { meta: stored.meta, path: stored.path };
		} catch {
			return null;
		}
	}

	async evictRemote(maxBytes: number) {
		const remote = this.remote;
		if (!remote) return { removed: 0, bytes: 0 };
		const prefix = `${CACHE_NAMESPACE}/v${CACHE_FORMAT_VERSION}/`;
		const listing = await remote.list(prefix);
		const groups = new Map<
			string,
			{ keys: string[]; bytes: number; modifiedAt: number }
		>();
		for (const entry of listing) {
			const rest = entry.key.slice(prefix.length).split("/");
			const kind = rest[0];
			const key = rest[1];
			if (!kind || !key) continue;
			const groupKey = `${kind}/${key}`;
			const group = groups.get(groupKey) ?? {
				keys: [],
				bytes: 0,
				modifiedAt: entry.modifiedAt,
			};
			group.keys.push(entry.key);
			group.modifiedAt = Math.max(group.modifiedAt, entry.modifiedAt);
			groups.set(groupKey, group);
		}
		const sizes = new Map<string, number>();
		for (const [groupKey, group] of groups) {
			let bytes = 0;
			for (const objectKey of group.keys) {
				try {
					const head = await remote.head(objectKey);
					if (head) bytes += head.size;
				} catch {}
			}
			sizes.set(groupKey, bytes);
		}
		const ordered = [...groups.entries()]
			.map(([groupKey, group]) => ({
				groupKey,
				keys: group.keys,
				bytes: sizes.get(groupKey) ?? 0,
				modifiedAt: group.modifiedAt,
			}))
			.sort((a, b) => a.modifiedAt - b.modifiedAt);
		const total = ordered.reduce((sum, group) => sum + group.bytes, 0);
		let remaining = total;
		let removed = 0;
		for (const group of ordered) {
			if (remaining <= maxBytes) break;
			for (const objectKey of group.keys) {
				try {
					await remote.delete(objectKey);
				} catch {}
			}
			remaining -= group.bytes;
			removed++;
		}
		return { removed, bytes: Math.max(0, remaining) };
	}
}

export function createRenderCache(options: {
	root: string;
	env?: CacheEnv;
	remote?: CacheObjectStore;
}): RenderCache {
	return new RenderCache({
		root: options.root,
		env: options.env ?? process.env,
		remote: options.remote,
	});
}
