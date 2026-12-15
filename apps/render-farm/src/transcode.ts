import { open } from "node:fs/promises";
import { canRemuxMoov } from "./mp4";

// Mirrors crates/render-farm/src/project.rs: sources are user uploads, and
// decoding allocates per pixel.
export const MAX_SOURCE_PIXELS = 40_000_000;
export const MAX_SOURCE_SIDE = 16_384;
export const MAX_DECODE_PIXELS =
	MAX_SOURCE_PIXELS + 80 * MAX_SOURCE_SIDE + 1024;
const DECODE_LIMIT = ["-max_pixels", String(MAX_DECODE_PIXELS)];

/**
 * ffmpeg arguments that re-encode a recording's video track into an H.264 MP4
 * the planner can index: a keyframe every `keyframeSeconds`, no B-frames
 * (the index orders samples by decode time), source timestamps kept as they
 * are (browser recordings are variable frame rate) and the moov up front.
 */
export function transcodeArgs(
	input: string,
	output: string,
	keyframeSeconds: number,
	encoder: string,
) {
	const nvenc = encoder === "h264_nvenc";
	return [
		"-hide_banner",
		"-nostdin",
		"-y",
		"-loglevel",
		"error",
		"-progress",
		"pipe:1",
		"-nostats",
		...(nvenc ? ["-hwaccel", "cuda"] : []),
		...DECODE_LIMIT,
		"-i",
		input,
		"-map",
		"0:v:0",
		"-an",
		"-fps_mode",
		"passthrough",
		...(nvenc ? [] : ["-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2"]),
		"-pix_fmt",
		"yuv420p",
		"-c:v",
		encoder,
		...(nvenc
			? // p1: NVENC is the bottleneck here; p4 took 1.8x as long on a 3K
				// recording for ~11% smaller files at the same quality target.
				["-preset", "p1", "-rc", "vbr", "-cq", "19", "-b:v", "0"]
			: ["-preset", "veryfast", "-crf", "18"]),
		"-bf",
		"0",
		"-force_key_frames",
		`expr:gte(t,n_forced*${keyframeSeconds})`,
		...(nvenc ? ["-forced-idr", "1"] : []),
		"-movflags",
		"+faststart",
		output,
	];
}

export function encodedSeconds(line: string) {
	const match = line.match(/^out_time_(?:us|ms)=(\d+)$/);
	return match ? Number(match[1]) / 1_000_000 : null;
}

export const MAX_REMUX_KEYFRAME_GAP_SECONDS = 4;

export function streamProbeArgs(input: string) {
	return [
		"-v",
		"error",
		"-select_streams",
		"v:0",
		"-show_entries",
		"stream=codec_name,pix_fmt,has_b_frames,width,height",
		"-of",
		"compact=p=0:nk=0",
		...DECODE_LIMIT,
		input,
	];
}

export function probeArgs(input: string) {
	return [
		"-v",
		"error",
		"-select_streams",
		"v:0",
		"-show_entries",
		"stream=codec_name,pix_fmt,has_b_frames,width,height:packet=pts_time,dts_time,flags",
		"-of",
		"compact=p=0:nk=0",
		...DECODE_LIMIT,
		input,
	];
}

export function sourceSizeError(probe: string) {
	const width = Number(probe.match(/(?:^|\|)width=(\d+)/m)?.[1]);
	const height = Number(probe.match(/(?:^|\|)height=(\d+)/m)?.[1]);
	if (!width || !height) return null;
	if (
		width * height <= MAX_SOURCE_PIXELS &&
		Math.max(width, height) <= MAX_SOURCE_SIDE
	) {
		return null;
	}
	return `the recording is ${width}x${height}, larger than cloud export supports (${MAX_SOURCE_PIXELS} pixels, ${MAX_SOURCE_SIDE} on a side)`;
}

export function canRemuxStream(probe: string) {
	const codec = probe.match(/codec_name=([^|\n]+)/)?.[1];
	const pixelFormat = probe.match(/pix_fmt=([^|\n]+)/)?.[1];
	const reorderedFrames = probe.match(/has_b_frames=([^|\n]+)/)?.[1];
	return (
		codec === "h264" && pixelFormat === "yuv420p" && reorderedFrames === "0"
	);
}

/**
 * Whether a probed source can be copied into an indexed MP4 without
 * re-encoding: H.264 4:2:0 (what browsers record as MP4) whose keyframes are
 * close enough together for chunks to start near any point.
 */
export function canRemux(probe: string) {
	if (!canRemuxStream(probe)) return false;
	const keyframes: number[] = [];
	let last = 0;
	for (const line of probe.split("\n")) {
		if (!line.startsWith("pts_time=")) continue;
		const packet = Object.fromEntries(
			line.split("|").map((field) => field.split("=")),
		);
		const time = Number(packet.pts_time);
		const decodeTime = Number(packet.dts_time);
		if (!Number.isFinite(time) || time !== decodeTime || time < last) {
			return false;
		}
		last = time;
		if (packet.flags?.includes("K")) keyframes.push(time);
	}
	if (keyframes.length === 0) return false;
	keyframes.sort((a, b) => a - b);
	let previous = 0;
	for (const time of [...keyframes, last]) {
		if (time - previous > MAX_REMUX_KEYFRAME_GAP_SECONDS) return false;
		previous = time;
	}
	return true;
}

const HEAD_PROBE_BYTES = 128 * 1024;
const HOP_PROBE_BYTES = 64 * 1024;
const SPECULATIVE_TAIL_BYTES = 4 * 1024 * 1024;
const DEFAULT_MAX_MOOV_BYTES = 64 * 1024 * 1024;
const MAX_TOP_LEVEL_BOXES = 64;
const MAX_RANGE_HOPS = 8;

type MoovLocation =
	| { kind: "moov"; start: number; size: number }
	| { kind: "next"; offset: number }
	| { kind: "none" };

function locateMoovInWindow(
	data: Uint8Array,
	baseOffset: number,
	fileSize: number,
): MoovLocation {
	const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
	let rel = 0;
	for (let boxIndex = 0; boxIndex < MAX_TOP_LEVEL_BOXES; boxIndex++) {
		if (rel + 8 > data.byteLength) {
			const abs = baseOffset + rel;
			return abs < fileSize ? { kind: "next", offset: abs } : { kind: "none" };
		}
		for (let i = 4; i < 8; i++) {
			const code = data[rel + i] ?? 0;
			if (code < 0x20 || code > 0x7e) return { kind: "none" };
		}
		const type = String.fromCharCode(...data.subarray(rel + 4, rel + 8));
		const rawSize = view.getUint32(rel);
		let headerSize = 8;
		let size = rawSize;
		if (rawSize === 1) {
			if (rel + 16 > data.byteLength) {
				return { kind: "next", offset: baseOffset + rel };
			}
			const bigSize = view.getBigUint64(rel + 8);
			if (bigSize < 16n || bigSize > BigInt(Number.MAX_SAFE_INTEGER)) {
				return { kind: "none" };
			}
			size = Number(bigSize);
			headerSize = 16;
		} else if (rawSize === 0) {
			size = fileSize - (baseOffset + rel);
		}
		if (size < headerSize || baseOffset + rel + size > fileSize) {
			return { kind: "none" };
		}
		if (type === "moov") {
			return { kind: "moov", start: baseOffset + rel, size };
		}
		if (type === "moof" || type === "mfra") return { kind: "none" };
		const absNext = baseOffset + rel + size;
		if (absNext >= fileSize) return { kind: "none" };
		if (rel + size >= data.byteLength) {
			return { kind: "next", offset: absNext };
		}
		rel += size;
	}
	return { kind: "none" };
}

type RangeReader = {
	readRange: (
		start: number,
		endInclusive: number,
	) => Promise<Uint8Array | null>;
};

async function readMoovFromSource(
	reader: RangeReader,
	fileSize: number,
	initialWindow: Uint8Array,
	maxMoovBytes: number,
): Promise<Uint8Array | null> {
	let window = initialWindow;
	let baseOffset = 0;
	for (let hop = 0; hop < MAX_RANGE_HOPS; hop++) {
		const found = locateMoovInWindow(window, baseOffset, fileSize);
		if (found.kind === "none") return null;
		if (found.kind === "moov") {
			if (found.size > maxMoovBytes) return null;
			const relStart = found.start - baseOffset;
			const relEnd = relStart + found.size;
			if (relStart >= 0 && relEnd <= window.byteLength) {
				return window.subarray(relStart, relEnd);
			}
			if (relStart >= 0 && relStart < window.byteLength) {
				const have = window.subarray(relStart);
				const restStart = baseOffset + window.byteLength;
				const restEnd = found.start + found.size - 1;
				const rest = await reader.readRange(restStart, restEnd);
				if (!rest || rest.byteLength !== restEnd - restStart + 1) return null;
				const combined = new Uint8Array(found.size);
				combined.set(have, 0);
				combined.set(rest, have.byteLength);
				return combined;
			}
			const moov = await reader.readRange(
				found.start,
				found.start + found.size - 1,
			);
			if (!moov || moov.byteLength !== found.size) return null;
			return moov;
		}
		if (found.offset <= baseOffset) return null;
		const remaining = fileSize - found.offset;
		if (remaining < 8) return null;
		const fetchLen =
			remaining <= Math.min(SPECULATIVE_TAIL_BYTES, maxMoovBytes)
				? remaining
				: Math.min(HOP_PROBE_BYTES, remaining);
		const nextWindow = await reader.readRange(
			found.offset,
			found.offset + fetchLen - 1,
		);
		if (!nextWindow || nextWindow.byteLength !== fetchLen) return null;
		baseOffset = found.offset;
		window = nextWindow;
	}
	return null;
}

async function readResponseBytes(
	response: Response,
	maxBytes: number,
	onProgress?: () => void,
): Promise<Uint8Array | null> {
	const contentLength = response.headers.get("content-length");
	if (contentLength !== null) {
		const parsed = Number(contentLength);
		if (!Number.isSafeInteger(parsed) || parsed < 0 || parsed > maxBytes) {
			await response.body?.cancel();
			return null;
		}
	}
	if (!response.body) return new Uint8Array(0);
	const reader = response.body.getReader();
	const chunks: Uint8Array[] = [];
	let total = 0;
	try {
		for (;;) {
			const { done, value } = await reader.read();
			if (done) break;
			total += value.byteLength;
			if (total > maxBytes) {
				await reader.cancel();
				return null;
			}
			chunks.push(value);
			onProgress?.();
		}
	} finally {
		reader.releaseLock();
	}
	if (chunks.length === 1) return chunks[0] as Uint8Array;
	const out = new Uint8Array(total);
	let offset = 0;
	for (const chunk of chunks) {
		out.set(chunk, offset);
		offset += chunk.byteLength;
	}
	return out;
}

async function readHttpMoov(
	url: string,
	maxMoovBytes: number,
	signal?: AbortSignal,
	onProgress?: () => void,
): Promise<{ moov: Uint8Array; fileSize: number } | null> {
	signal?.throwIfAborted();
	const initial = await fetch(url, {
		headers: { range: `bytes=0-${HEAD_PROBE_BYTES - 1}` },
		signal,
	});
	let fileSize: number;
	let head: Uint8Array | null;
	const etag = initial.headers.get("etag");
	if (initial.status === 206) {
		const match = initial.headers
			.get("content-range")
			?.match(/^bytes (\d+)-(\d+)\/(\d+)$/);
		if (!match) {
			await initial.body?.cancel();
			return null;
		}
		const rangeStart = Number(match[1]);
		const rangeEnd = Number(match[2]);
		fileSize = Number(match[3]);
		if (
			rangeStart !== 0 ||
			!Number.isSafeInteger(fileSize) ||
			fileSize < 8 ||
			rangeEnd < rangeStart ||
			rangeEnd >= fileSize
		) {
			await initial.body?.cancel();
			return null;
		}
		const expected = rangeEnd - rangeStart + 1;
		if (expected > HEAD_PROBE_BYTES) {
			await initial.body?.cancel();
			return null;
		}
		head = await readResponseBytes(initial, expected, onProgress);
		if (!head || head.byteLength !== expected) return null;
	} else if (initial.status === 200) {
		const lengthHeader = initial.headers.get("content-length");
		const parsedLength = lengthHeader !== null ? Number(lengthHeader) : NaN;
		if (
			!Number.isSafeInteger(parsedLength) ||
			parsedLength < 8 ||
			parsedLength > HEAD_PROBE_BYTES
		) {
			await initial.body?.cancel();
			return null;
		}
		head = await readResponseBytes(initial, HEAD_PROBE_BYTES, onProgress);
		if (!head || head.byteLength !== parsedLength) return null;
		fileSize = head.byteLength;
	} else {
		await initial.body?.cancel();
		return null;
	}

	const reader: RangeReader = {
		async readRange(start, endInclusive) {
			signal?.throwIfAborted();
			const expected = endInclusive - start + 1;
			if (expected <= 0 || expected > maxMoovBytes) return null;
			const response = await fetch(url, {
				headers: { range: `bytes=${start}-${endInclusive}` },
				signal,
			});
			if (response.status !== 206) {
				await response.body?.cancel();
				return null;
			}
			const nextEtag = response.headers.get("etag");
			if (etag && nextEtag && nextEtag !== etag) {
				await response.body?.cancel();
				return null;
			}
			const match = response.headers
				.get("content-range")
				?.match(/^bytes (\d+)-(\d+)\/(\d+)$/);
			if (
				!match ||
				Number(match[1]) !== start ||
				Number(match[2]) !== endInclusive ||
				Number(match[3]) !== fileSize
			) {
				await response.body?.cancel();
				return null;
			}
			const bytes = await readResponseBytes(response, expected, onProgress);
			if (!bytes || bytes.byteLength !== expected) return null;
			return bytes;
		},
	};

	const moov = await readMoovFromSource(reader, fileSize, head, maxMoovBytes);
	return moov ? { moov, fileSize } : null;
}

async function readLocalMoov(
	path: string,
	maxMoovBytes: number,
	signal?: AbortSignal,
	onProgress?: () => void,
): Promise<{ moov: Uint8Array; fileSize: number } | null> {
	signal?.throwIfAborted();
	const handle = await open(path, "r");
	try {
		const { size: fileSize } = await handle.stat();
		if (!Number.isSafeInteger(fileSize) || fileSize < 8) return null;
		const readSlice = async (start: number, endInclusive: number) => {
			signal?.throwIfAborted();
			const length = endInclusive - start + 1;
			if (length <= 0 || length > maxMoovBytes) return null;
			const buffer = new Uint8Array(length);
			let filled = 0;
			while (filled < length) {
				const { bytesRead } = await handle.read(
					buffer,
					filled,
					length - filled,
					start + filled,
				);
				if (bytesRead === 0) return null;
				filled += bytesRead;
				onProgress?.();
			}
			return buffer;
		};
		const headLen = Math.min(fileSize, HEAD_PROBE_BYTES);
		const head = await readSlice(0, headLen - 1);
		if (!head) return null;
		const moov = await readMoovFromSource(
			{ readRange: readSlice },
			fileSize,
			head,
			maxMoovBytes,
		);
		return moov ? { moov, fileSize } : null;
	} finally {
		await handle.close();
	}
}

export async function probeMoovRemux(
	input: string,
	options: {
		signal?: AbortSignal;
		onProgress?: () => void;
		maxMoovBytes?: number;
	} = {},
): Promise<boolean | null> {
	const { signal, onProgress, maxMoovBytes = DEFAULT_MAX_MOOV_BYTES } = options;
	signal?.throwIfAborted();
	try {
		const result = /^https?:\/\//i.test(input)
			? await readHttpMoov(input, maxMoovBytes, signal, onProgress)
			: await readLocalMoov(input, maxMoovBytes, signal, onProgress);
		if (!result) return null;
		return canRemuxMoov(
			result.moov,
			MAX_REMUX_KEYFRAME_GAP_SECONDS,
			result.fileSize,
		);
	} catch (error) {
		if (signal?.aborted) throw signal.reason ?? error;
		return null;
	}
}

export type ProbeResult = {
	output: string;
	exitCode: number;
};

async function spawnFfprobe(
	args: string[],
	signal?: AbortSignal,
	onProgress?: () => void,
): Promise<ProbeResult> {
	signal?.throwIfAborted();
	const probe = Bun.spawn(["ffprobe", ...args], {
		stdout: "pipe",
		stderr: "ignore",
	});
	const onAbort = () => probe.kill("SIGKILL");
	signal?.addEventListener("abort", onAbort, { once: true });
	try {
		const decoder = new TextDecoder();
		let output = "";
		for await (const bytes of probe.stdout) {
			output += decoder.decode(bytes, { stream: true });
			onProgress?.();
		}
		output += decoder.decode();
		const exitCode = await probe.exited;
		return { output, exitCode };
	} finally {
		signal?.removeEventListener("abort", onAbort);
		if (probe.exitCode === null) {
			probe.kill("SIGKILL");
			await probe.exited;
		}
	}
}

export async function decideRemux(
	input: string,
	options: {
		signal?: AbortSignal;
		onProgress?: () => void;
		maxMoovBytes?: number;
		runProbe?: (args: string[]) => Promise<ProbeResult>;
	} = {},
): Promise<{ remux: boolean; path: "header" | "moov" | "packet" }> {
	const { signal, onProgress, maxMoovBytes } = options;
	const runProbe =
		options.runProbe ?? ((args) => spawnFfprobe(args, signal, onProgress));
	signal?.throwIfAborted();
	const headerProbe = await runProbe(streamProbeArgs(input));
	const tooLarge = sourceSizeError(headerProbe.output);
	if (tooLarge) throw new Error(tooLarge);
	signal?.throwIfAborted();
	if (headerProbe.exitCode !== 0 || !canRemuxStream(headerProbe.output)) {
		return { remux: false, path: "header" };
	}
	const moovDecision = await probeMoovRemux(input, {
		signal,
		onProgress,
		maxMoovBytes,
	});
	signal?.throwIfAborted();
	if (moovDecision !== null) {
		return { remux: moovDecision, path: "moov" };
	}
	const packetProbe = await runProbe(probeArgs(input));
	const packetTooLarge = sourceSizeError(packetProbe.output);
	if (packetTooLarge) throw new Error(packetTooLarge);
	signal?.throwIfAborted();
	return {
		remux: packetProbe.exitCode === 0 && canRemux(packetProbe.output),
		path: "packet",
	};
}

export function remuxArgs(input: string, output: string) {
	return [
		"-hide_banner",
		"-nostdin",
		"-y",
		"-loglevel",
		"error",
		"-progress",
		"pipe:1",
		"-nostats",
		...DECODE_LIMIT,
		"-i",
		input,
		"-map",
		"0:v:0",
		"-an",
		"-c:v",
		"copy",
		"-movflags",
		"+faststart",
		output,
	];
}
