import {
	appendFileSync,
	existsSync,
	mkdtempSync,
	readFileSync,
	rmSync,
	statSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { FileSpec } from "../src/materialize";
import {
	cacheToolVersion,
	RenderCache,
	sha256Hex,
	videoCacheKey,
} from "../src/render-cache";

const FFMPEG = existsSync("/opt/homebrew/opt/ffmpeg@7/bin/ffmpeg")
	? "/opt/homebrew/opt/ffmpeg@7/bin/ffmpeg"
	: "ffmpeg";
const FPS = 24;
const CHUNK_FRAMES = 96;
const CHUNKS = 6;
const root = mkdtempSync(join(tmpdir(), "rf-cache-bench-"));
const fixture = join(root, "fixture.mp4");
const seconds = (CHUNKS * CHUNK_FRAMES) / FPS;

function run(command: string[]) {
	const result = Bun.spawnSync(command, { stdout: "pipe", stderr: "pipe" });
	if (result.exitCode !== 0) {
		throw new Error(
			`${command[0]} failed: ${new TextDecoder().decode(result.stderr)}`,
		);
	}
	return result;
}

let childCpuUs = 0;
function runEncoder(command: string[]) {
	const result = run(command);
	const cpu = result.resourceUsage?.cpuTime;
	if (cpu) {
		childCpuUs += Number(cpu.user + cpu.system);
	}
}

run([
	FFMPEG,
	"-hide_banner",
	"-loglevel",
	"error",
	"-y",
	"-f",
	"lavfi",
	"-i",
	`testsrc2=size=320x180:rate=${FPS}`,
	"-f",
	"lavfi",
	"-i",
	"sine=frequency=440:sample_rate=48000",
	"-t",
	String(seconds),
	"-c:v",
	"libx264",
	"-preset",
	"ultrafast",
	"-pix_fmt",
	"yuv420p",
	"-c:a",
	"aac",
	"-shortest",
	fixture,
]);

const sourceSize = statSync(fixture).size;
const sourceHash = sha256Hex(new Uint8Array(readFileSync(fixture)));
const sourceSpec: FileSpec = {
	path: "content/display.mp4",
	key: "fixture/display.mp4",
	size: sourceSize,
	ranges: "all",
	etag: sourceHash,
};
const projectSpec: FileSpec = {
	path: "project-config.json",
	key: "project/v1/project-config.json",
	size: 128,
	ranges: "all",
	etag: "project-v1",
};
const cacheRoot = join(root, "cache");
const cache = new RenderCache({
	root: cacheRoot,
	env: { RF_CACHE_REMOTE: "0" },
});
const toolVersion = cacheToolVersion({});

function chunkSpec(index: number, frames: number) {
	const startFrame = index * CHUNK_FRAMES;
	const endFrame = startFrame + frames;
	const key = videoCacheKey({
		fps: FPS,
		resolution: [320, 180],
		bpp: 0.3,
		frames: [startFrame, endFrame],
		threads: 2,
		files: [sourceSpec, projectSpec],
		audio: null,
		toolVersion,
		encoder: "libx264",
	});
	return { index, startFrame, frames, key };
}

function encodeChunk(spec: ReturnType<typeof chunkSpec>, destination: string) {
	const start = spec.startFrame / FPS;
	const duration = spec.frames / FPS;
	runEncoder([
		FFMPEG,
		"-hide_banner",
		"-nostdin",
		"-y",
		"-loglevel",
		"error",
		"-ss",
		String(start),
		"-t",
		String(duration),
		"-i",
		fixture,
		"-an",
		"-frames:v",
		String(spec.frames),
		"-c:v",
		"libx264",
		"-preset",
		"veryfast",
		"-crf",
		"28",
		"-pix_fmt",
		"yuv420p",
		"-bf",
		"0",
		"-g",
		"48",
		"-keyint_min",
		"48",
		"-sc_threshold",
		"0",
		"-threads",
		"2",
		"-f",
		"h264",
		destination,
	]);
	return statSync(destination).size;
}

function draft(spec: ReturnType<typeof chunkSpec>, bytes: number) {
	const base = Math.floor(bytes / spec.frames);
	const sizes = Array.from({ length: spec.frames }, (_, frame) =>
		frame < spec.frames - 1 ? base : bytes - base * (spec.frames - 1),
	);
	return {
		toolVersion,
		encoder: "libx264",
		fps: FPS,
		frames: [spec.startFrame, spec.startFrame + spec.frames],
		width: 320,
		height: 180,
		sizes,
		keyframes: [0],
		extradata: "AAAA",
		videoBytes: bytes,
		videoRuns: [{ first: spec.startFrame, count: spec.frames, offset: 0 }],
		audioRuns: [],
		videoBlocks: [{ rawStart: 0, rawEnd: bytes, payloadOffset: 0 }],
		audioPackets: null,
	};
}

type JobStats = {
	label: string;
	chunksRendered: number;
	chunksReused: number;
	chunksStitched: number;
	bytesEncoded: number;
	bytesCacheRead: number;
	bytesWritten: number;
	wallMs: number;
	cpuMs: number;
	parentCpuMs: number;
	childEncoderCpuMs: number;
	outputBytes: number;
	outputSha256: string;
	chunkSha256: string[];
};

async function runJob(options: {
	label: string;
	useCache: boolean;
	editLastChunkFrames?: number;
}): Promise<JobStats> {
	const specs = Array.from({ length: CHUNKS }, (_, index) =>
		chunkSpec(
			index,
			index === CHUNKS - 1 && options.editLastChunkFrames
				? options.editLastChunkFrames
				: CHUNK_FRAMES,
		),
	);
	const work = mkdtempSync(join(root, "job-"));
	const output = join(work, "stitched.h264");
	writeFileSync(output, new Uint8Array());
	const cpuBefore = process.cpuUsage();
	const childCpuBefore = childCpuUs;
	const started = performance.now();
	let chunksRendered = 0;
	let chunksReused = 0;
	let bytesEncoded = 0;
	let bytesCacheRead = 0;
	let bytesWritten = 0;
	const chunkSha256: string[] = [];
	for (const spec of specs) {
		let payload: Uint8Array;
		if (options.useCache) {
			const hit = cache.lookupLocal("video", spec.key);
			if (hit) {
				chunksReused++;
				payload = new Uint8Array(readFileSync(hit.path));
				bytesCacheRead += payload.byteLength;
			} else {
				const raw = join(work, `chunk-${spec.index}.h264`);
				bytesEncoded += encodeChunk(spec, raw);
				chunksRendered++;
				const stored = await cache.store(
					"video",
					spec.key,
					raw,
					draft(spec, statSync(raw).size),
				);
				bytesWritten += statSync(stored.path).size;
				payload = new Uint8Array(readFileSync(stored.path));
			}
		} else {
			const raw = join(work, `chunk-${spec.index}.h264`);
			bytesEncoded += encodeChunk(spec, raw);
			chunksRendered++;
			payload = new Uint8Array(readFileSync(raw));
		}
		chunkSha256.push(sha256Hex(payload));
		appendFileSync(output, payload);
		bytesWritten += payload.byteLength;
	}
	const outputBytes = readFileSync(output);
	const cpu = process.cpuUsage(cpuBefore);
	const parentCpuMs = (cpu.user + cpu.system) / 1000;
	const childCpuMs = (childCpuUs - childCpuBefore) / 1000;
	const wallMs = performance.now() - started;
	rmSync(work, { recursive: true, force: true });
	return {
		label: options.label,
		chunksRendered,
		chunksReused,
		chunksStitched: specs.length,
		bytesEncoded,
		bytesCacheRead,
		bytesWritten,
		wallMs: Math.round(wallMs * 10) / 10,
		cpuMs: Math.round((parentCpuMs + childCpuMs) * 10) / 10,
		parentCpuMs: Math.round(parentCpuMs * 10) / 10,
		childEncoderCpuMs: Math.round(childCpuMs * 10) / 10,
		outputBytes: outputBytes.byteLength,
		outputSha256: sha256Hex(outputBytes),
		chunkSha256,
	};
}

const before = await runJob({ label: "BEFORE uncached", useCache: false });
const populate = await runJob({ label: "cold cache populate", useCache: true });
const repeat = await runJob({
	label: "AFTER repeat (no changes)",
	useCache: true,
});
const partial = await runJob({
	label: "AFTER partial edit (last chunk input changed)",
	useCache: true,
	editLastChunkFrames: 72,
});

const evidence = {
	fixture: {
		seconds,
		fps: FPS,
		width: 320,
		height: 180,
		bytes: sourceSize,
		sha256: sourceHash,
		chunks: CHUNKS,
		chunkFrames: CHUNK_FRAMES,
	},
	results: [before, populate, repeat, partial],
	checks: {
		repeatEqualsBefore: repeat.outputSha256 === before.outputSha256,
		coldEqualsBefore: populate.outputSha256 === before.outputSha256,
		partialPrefixReused: partial.chunkSha256
			.slice(0, CHUNKS - 1)
			.every((hash, index) => hash === before.chunkSha256[index]),
		partialLastChanged:
			partial.chunkSha256[CHUNKS - 1] !== before.chunkSha256[CHUNKS - 1],
	},
	cacheStats: cache.local.stats(),
};
console.log(JSON.stringify(evidence, null, 2));
rmSync(root, { recursive: true, force: true });
