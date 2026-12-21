import { createHash } from "node:crypto";
import { lstat } from "node:fs/promises";
import { isAbsolute } from "node:path";
import { fileURLToPath } from "node:url";
import { z } from "zod";
import { spawnNode as spawn } from "./media-spawn";
import {
	RecordingTimingError,
	readRecordingVideoTiming,
} from "./recording-timing";
import { registerSubprocess, unregisterSubprocess } from "./subprocess";

export class RecordingPacketMismatchError extends Error {}

interface PacketStream {
	index: number;
	codec_type: "video" | "audio";
	time_base: string;
	[key: string]: unknown;
}

const STREAM_FIELDS =
	"index,start_pts,codec_type,codec_name,profile,level,codec_tag_string,width,height,sample_aspect_ratio,pix_fmt,color_range,color_space,color_transfer,color_primaries,chroma_location,field_order,refs,sample_fmt,sample_rate,channels,channel_layout,time_base,extradata_hash";

const MAX_INSPECTOR_LINE_LENGTH = 65536;
const HASH_BATCH_CAPACITY = 65536;

const UTF8_DECODER = new TextDecoder("utf-8", { ignoreBOM: true });

const PACKET_PREFIX = Buffer.from("packet|", "ascii");
const MURMUR3_PREFIX = Buffer.from("murmur3:", "ascii");
const SHA256_PREFIX = Buffer.from("SHA256:", "ascii");
const KEY_STREAM_INDEX = Buffer.from("stream_index", "ascii");
const KEY_DURATION = Buffer.from("duration", "ascii");
const KEY_DATA_HASH = Buffer.from("data_hash", "ascii");
const KEY_FLAGS = Buffer.from("flags", "ascii");

const CANON_HEAD = Buffer.from("packet|stream_index=", "ascii");
const CANON_HEAD_0 = CANON_HEAD.readUInt32LE(0);
const CANON_HEAD_1 = CANON_HEAD.readUInt32LE(4);
const CANON_HEAD_2 = CANON_HEAD.readUInt32LE(8);
const CANON_HEAD_3 = CANON_HEAD.readUInt32LE(12);
const CANON_HEAD_4 = CANON_HEAD.readUInt32LE(16);

const CANON_PTS = Buffer.from("|pts=", "ascii");
const CANON_PTS_0 = CANON_PTS.readUInt32LE(0);
const CANON_DTS = Buffer.from("|dts=", "ascii");
const CANON_DTS_0 = CANON_DTS.readUInt32LE(0);
const CANON_DUR = Buffer.from("|duration=", "ascii");
const CANON_DUR_0 = CANON_DUR.readUInt32LE(0);
const CANON_DUR_1 = CANON_DUR.readUInt32LE(4);
const CANON_DUR_2 = CANON_DUR.readUInt16LE(8);
const CANON_SIZE = Buffer.from("|size=", "ascii");
const CANON_SIZE_0 = CANON_SIZE.readUInt32LE(0);
const CANON_SIZE_1 = CANON_SIZE.readUInt16LE(4);
const CANON_FLAGS = Buffer.from("|flags=", "ascii");
const CANON_FLAGS_0 = CANON_FLAGS.readUInt32LE(0);
const CANON_FLAGS_1 = CANON_FLAGS.readUInt16LE(4);
const CANON_HASH = Buffer.from("|data_hash=", "ascii");
const CANON_HASH_0 = CANON_HASH.readUInt32LE(0);
const CANON_HASH_1 = CANON_HASH.readUInt32LE(4);
const CANON_HASH_2 = CANON_HASH.readUInt16LE(8);
const MURMUR3_0 = MURMUR3_PREFIX.readUInt32LE(0);
const MURMUR3_1 = MURMUR3_PREFIX.readUInt32LE(4);
const SHA256_0 = SHA256_PREFIX.readUInt32LE(0);
const SHA256_1 = SHA256_PREFIX.readUInt16LE(4);

const JSON_PREFIX_N = Buffer.from('{"n":', "ascii");
const JSON_MID_PTS = Buffer.from(',"pts":"', "ascii");
const JSON_MID_DTS = Buffer.from('","dts":"', "ascii");
const JSON_MID_FLAGS = Buffer.from('","flags":"', "ascii");
const JSON_MID_CONTENT_SIZE_FIRST = Buffer.from(
	'","content":{"size":"',
	"ascii",
);
const JSON_MID_SIZE_TO_HASH = Buffer.from('","data_hash":"', "ascii");
const JSON_MID_CONTENT_HASH_FIRST = Buffer.from(
	'","content":{"data_hash":"',
	"ascii",
);
const JSON_MID_HASH_TO_SIZE = Buffer.from('","size":"', "ascii");
const JSON_SUFFIX_END = Buffer.from('"}}\n', "ascii");

const J_PREFIX_0 = JSON_PREFIX_N.readUInt32LE(0);
const J_PTS_0 = JSON_MID_PTS.readUInt32LE(0);
const J_PTS_1 = JSON_MID_PTS.readUInt32LE(4);
const J_DTS_0 = JSON_MID_DTS.readUInt32LE(0);
const J_DTS_1 = JSON_MID_DTS.readUInt32LE(4);
const J_FLAGS_0 = JSON_MID_FLAGS.readUInt32LE(0);
const J_FLAGS_1 = JSON_MID_FLAGS.readUInt32LE(4);
const J_FLAGS_2 = JSON_MID_FLAGS.readUInt16LE(8);
const J_CSF_0 = JSON_MID_CONTENT_SIZE_FIRST.readUInt32LE(0);
const J_CSF_1 = JSON_MID_CONTENT_SIZE_FIRST.readUInt32LE(4);
const J_CSF_2 = JSON_MID_CONTENT_SIZE_FIRST.readUInt32LE(8);
const J_CSF_3 = JSON_MID_CONTENT_SIZE_FIRST.readUInt32LE(12);
const J_CSF_4 = JSON_MID_CONTENT_SIZE_FIRST.readUInt32LE(16);
const J_STH_0 = JSON_MID_SIZE_TO_HASH.readUInt32LE(0);
const J_STH_1 = JSON_MID_SIZE_TO_HASH.readUInt32LE(4);
const J_STH_2 = JSON_MID_SIZE_TO_HASH.readUInt32LE(8);
const J_STH_3 = JSON_MID_SIZE_TO_HASH.readUInt16LE(12);
const J_END_0 = JSON_SUFFIX_END.readUInt32LE(0);

const DIGIT0 = new Uint8Array(100);
const DIGIT1 = new Uint8Array(100);
for (let i = 0; i < 100; i++) {
	DIGIT0[i] = 48 + Math.floor(i / 10);
	DIGIT1[i] = 48 + (i % 10);
}

export async function consumeInspectorLines(
	chunks: AsyncIterable<unknown>,
	signal: AbortSignal,
	line: (value: string) => void,
): Promise<void> {
	let pending = "";
	for await (const chunk of chunks) {
		if (typeof chunk !== "string")
			throw new Error("Recording packet metadata is invalid");
		let start = 0;
		let newline = chunk.indexOf("\n");
		if (newline === -1) {
			if (pending.length + chunk.length > MAX_INSPECTOR_LINE_LENGTH)
				throw new Error("Recording packet metadata exceeds its bound");
			pending += chunk;
			continue;
		}
		if (pending.length > 0) {
			if (pending.length + newline > MAX_INSPECTOR_LINE_LENGTH)
				throw new Error("Recording packet metadata exceeds its bound");
			if (signal.aborted) signal.throwIfAborted();
			let firstLine: string;
			if (newline > 0) {
				const end =
					chunk.charCodeAt(newline - 1) === 13 ? newline - 1 : newline;
				firstLine = pending + chunk.slice(0, end);
			} else {
				firstLine =
					pending.charCodeAt(pending.length - 1) === 13
						? pending.slice(0, -1)
						: pending;
			}
			pending = "";
			line(firstLine);
			start = newline + 1;
			newline = chunk.indexOf("\n", start);
		}
		while (newline !== -1) {
			if (newline - start > MAX_INSPECTOR_LINE_LENGTH)
				throw new Error("Recording packet metadata exceeds its bound");
			if (signal.aborted) signal.throwIfAborted();
			const end =
				newline > start && chunk.charCodeAt(newline - 1) === 13
					? newline - 1
					: newline;
			line(chunk.slice(start, end));
			start = newline + 1;
			newline = chunk.indexOf("\n", start);
		}
		const remaining = chunk.length - start;
		if (remaining > MAX_INSPECTOR_LINE_LENGTH)
			throw new Error("Recording packet metadata exceeds its bound");
		if (remaining > 0) pending = chunk.slice(start);
	}
	if (pending) line(pending);
}

async function runInspectorProcess<T>(
	command: string,
	args: string[],
	signal: AbortSignal,
	encoding: "utf8" | null,
	consume: (stdout: AsyncIterable<unknown>) => Promise<T>,
) {
	signal.throwIfAborted();
	const child = spawn(command, args, { stdio: ["ignore", "pipe", "pipe"] });
	let error = "";
	child.stderr.setEncoding("utf8");
	child.stderr.on("data", (chunk: string) => {
		error = (error + chunk).slice(-8192);
	});
	const exited = new Promise<number>((resolve, reject) => {
		child.once("error", reject);
		child.once("close", (code) => resolve(code ?? -1));
	});
	if (!child.pid) {
		await exited;
		throw new Error("Recording packet inspector could not start");
	}
	const managed = registerSubprocess({
		pid: child.pid,
		exited,
		get exitCode() {
			return child.exitCode;
		},
		kill: (signal?: NodeJS.Signals | number) => child.kill(signal),
	});
	const stop = () => {
		child.kill("SIGKILL");
	};
	signal.addEventListener("abort", stop, { once: true });
	if (encoding) child.stdout.setEncoding(encoding);
	try {
		if (signal.aborted) stop();
		const value = await consume(child.stdout);
		const code = await exited;
		signal.throwIfAborted();
		return { code, hasDiagnostics: Boolean(error), value };
	} finally {
		stop();
		signal.removeEventListener("abort", stop);
		await exited.catch(() => {});
		unregisterSubprocess(managed);
	}
}

export async function runInspector(
	command: string,
	args: string[],
	signal: AbortSignal,
	line: (value: string) => void,
) {
	const result = await runInspectorProcess(
		command,
		args,
		signal,
		"utf8",
		(stdout) => consumeInspectorLines(stdout, signal, line),
	);
	return { code: result.code, hasDiagnostics: result.hasDiagnostics };
}

async function probe(
	path: string,
	args: string[],
	signal: AbortSignal,
	line: (value: string) => void,
) {
	const result = await runInspector(
		"ffprobe",
		[
			"-v",
			"error",
			"-err_detect",
			"explode",
			"-protocol_whitelist",
			"file",
			...args,
			path,
		],
		signal,
		line,
	);
	if (result.code !== 0 || result.hasDiagnostics)
		throw new Error("Recording packet inspection failed");
}

interface ParsedTimeBase {
	numBig: bigint;
	denBig: bigint;
	num: number;
	den: number;
	safe: boolean;
	maxSafeAbsVal: number;
	numCharLen: number;
	denCharLen: number;
}

function gcdBigInt(a: bigint, b: bigint): bigint {
	let x = a < 0n ? -a : a;
	let y = b < 0n ? -b : b;
	while (y !== 0n) {
		const t = x % y;
		x = y;
		y = t;
	}
	return x;
}

function gcdSafeInt(a: number, b: number): number {
	let x = a;
	let y = b;
	while (y !== 0) {
		const t = x % y;
		x = y;
		y = t;
	}
	return x;
}

function parseTimeBase(base: string): ParsedTimeBase {
	const slash = base.indexOf("/");
	if (
		slash <= 0 ||
		slash === base.length - 1 ||
		base.indexOf("/", slash + 1) !== -1
	)
		throw new Error("Recording packet timebase is invalid");
	const rawNumStr = base.slice(0, slash);
	const rawDenStr = base.slice(slash + 1);
	if (!/^\d+$/.test(rawNumStr) || !/^\d+$/.test(rawDenStr))
		throw new Error("Recording packet timebase is invalid");
	const rawNum = BigInt(rawNumStr);
	const rawDen = BigInt(rawDenStr);
	if (rawNum <= 0n || rawDen <= 0n)
		throw new Error("Recording packet timebase is invalid");
	const g = gcdBigInt(rawNum, rawDen);
	const numBig = rawNum / g;
	const denBig = rawDen / g;
	const safe =
		numBig <= BigInt(Number.MAX_SAFE_INTEGER) &&
		denBig <= BigInt(Number.MAX_SAFE_INTEGER);
	const num = safe ? Number(numBig) : 0;
	const den = safe ? Number(denBig) : 0;
	return {
		numBig,
		denBig,
		num,
		den,
		safe,
		maxSafeAbsVal: safe ? Math.floor(Number.MAX_SAFE_INTEGER / num) : 0,
		numCharLen: numBig.toString().length,
		denCharLen: denBig.toString().length,
	};
}

function writeUint32Ascii(buf: Uint8Array, pos: number, value: number): number {
	const v = value | 0;
	if (v < 100) {
		if (v < 10) {
			buf[pos] = 48 + v;
			return pos + 1;
		}
		buf[pos] = DIGIT0[v];
		buf[pos + 1] = DIGIT1[v];
		return pos + 2;
	}
	if (v < 10_000) {
		const hi = (v / 100) | 0;
		const lo = v - hi * 100;
		if (hi < 10) {
			buf[pos] = 48 + hi;
			buf[pos + 1] = DIGIT0[lo];
			buf[pos + 2] = DIGIT1[lo];
			return pos + 3;
		}
		buf[pos] = DIGIT0[hi];
		buf[pos + 1] = DIGIT1[hi];
		buf[pos + 2] = DIGIT0[lo];
		buf[pos + 3] = DIGIT1[lo];
		return pos + 4;
	}
	if (v < 1_000_000) {
		const hi = (v / 10_000) | 0;
		const rem = v - hi * 10_000;
		const mid = (rem / 100) | 0;
		const lo = rem - mid * 100;
		if (hi < 10) {
			buf[pos] = 48 + hi;
			buf[pos + 1] = DIGIT0[mid];
			buf[pos + 2] = DIGIT1[mid];
			buf[pos + 3] = DIGIT0[lo];
			buf[pos + 4] = DIGIT1[lo];
			return pos + 5;
		}
		buf[pos] = DIGIT0[hi];
		buf[pos + 1] = DIGIT1[hi];
		buf[pos + 2] = DIGIT0[mid];
		buf[pos + 3] = DIGIT1[mid];
		buf[pos + 4] = DIGIT0[lo];
		buf[pos + 5] = DIGIT1[lo];
		return pos + 6;
	}
	const hi = (v / 1_000_000) | 0;
	const rem = v - hi * 1_000_000;
	const cursor = writeUint32Ascii(buf, pos, hi);
	const p1 = (rem / 10_000) | 0;
	const r2 = rem - p1 * 10_000;
	const p2 = (r2 / 100) | 0;
	const p3 = r2 - p2 * 100;
	buf[cursor] = DIGIT0[p1];
	buf[cursor + 1] = DIGIT1[p1];
	buf[cursor + 2] = DIGIT0[p2];
	buf[cursor + 3] = DIGIT1[p2];
	buf[cursor + 4] = DIGIT0[p3];
	buf[cursor + 5] = DIGIT1[p3];
	return cursor + 6;
}

function writeSafeIntAscii(
	buf: Uint8Array,
	pos: number,
	value: number,
): number {
	let cursor = pos;
	let remaining = value;
	if (remaining < 0) {
		buf[cursor++] = 45;
		remaining = -remaining;
	}
	if (remaining <= 0x7fffffff) {
		return writeUint32Ascii(buf, cursor, remaining);
	}
	const start = cursor;
	while (remaining > 0) {
		const next = Math.floor(remaining / 10);
		buf[cursor++] = 48 + (remaining - next * 10);
		remaining = next;
	}
	let left = start;
	let right = cursor - 1;
	while (left < right) {
		const tmp = buf[left];
		buf[left] = buf[right];
		buf[right] = tmp;
		left++;
		right--;
	}
	return cursor;
}

function writeFixedBytes(out: Buffer, pos: number, src: Buffer): number {
	const len = src.length;
	src.copy(out, pos, 0, len);
	return pos + len;
}

function writeSliceBytes(
	out: Buffer,
	pos: number,
	src: Buffer,
	start: number,
	end: number,
): number {
	const len = end - start;
	if (len <= 12) {
		for (let i = 0; i < len; i++) out[pos + i] = src[start + i];
		return pos + len;
	}
	src.copy(out, pos, start, end);
	return pos + len;
}

function bytesStartsWith(
	buf: Uint8Array,
	start: number,
	prefix: Uint8Array,
): boolean {
	const len = prefix.length;
	for (let i = 0; i < len; i++) {
		if (buf[start + i] !== prefix[i]) return false;
	}
	return true;
}

function bytesEqualFixed(
	buf: Uint8Array,
	start: number,
	end: number,
	expected: Uint8Array,
): boolean {
	const len = expected.length;
	if (end - start !== len) return false;
	for (let i = 0; i < len; i++) {
		if (buf[start + i] !== expected[i]) return false;
	}
	return true;
}

function bytesEqualSlice(
	a: Uint8Array,
	aStart: number,
	aEnd: number,
	b: Uint8Array,
	bStart: number,
	bEnd: number,
): boolean {
	const len = aEnd - aStart;
	if (len !== bEnd - bStart) return false;
	for (let i = 0; i < len; i++) {
		if (a[aStart + i] !== b[bStart + i]) return false;
	}
	return true;
}

function hasHighByte(buf: Uint8Array, start: number, end: number): boolean {
	for (let i = start; i < end; i++) {
		if (buf[i] >= 0x80) return true;
	}
	return false;
}

function isSimpleCanonicalNonNegInt(
	buf: Uint8Array,
	start: number,
	end: number,
): boolean {
	const len = end - start;
	if (len === 0) return false;
	const first = buf[start];
	if (len === 1) return first >= 48 && first <= 57;
	if (first < 49 || first > 57) return false;
	for (let i = start + 1; i < end; i++) {
		const c = buf[i];
		if (c < 48 || c > 57) return false;
	}
	return true;
}

function isValidSignedIntBytes(
	buf: Uint8Array,
	start: number,
	end: number,
): boolean {
	if (start < 0 || start >= end) return false;
	let i = start;
	if (buf[i] === 45) {
		i++;
		if (i === end) return false;
	}
	for (; i < end; i++) {
		const d = buf[i] - 48;
		if (d < 0 || d > 9) return false;
	}
	return true;
}

function isValidPositiveSizeBytes(
	buf: Uint8Array,
	start: number,
	end: number,
): boolean {
	if (end <= start) return false;
	const first = buf[start];
	if (first < 49 || first > 57) return false;
	for (let i = start + 1; i < end; i++) {
		const c = buf[i];
		if (c < 48 || c > 57) return false;
	}
	return true;
}

function swarLowerHexBad4(w: number): number {
	const hi = w & 0x80808080;
	const d = ((w ^ 0x30303030) + 0x76767676) | 0;
	const a = w ^ 0x60606060;
	const notAlpha = (a + 0x79797979) | ~(a + 0x7f7f7f7f) | 0;
	return (hi | (d & notAlpha)) & 0x80808080;
}

function isLowerHex32Dv(dv: DataView, start: number): boolean {
	return (
		(swarLowerHexBad4(dv.getInt32(start, true)) |
			swarLowerHexBad4(dv.getInt32(start + 4, true)) |
			swarLowerHexBad4(dv.getInt32(start + 8, true)) |
			swarLowerHexBad4(dv.getInt32(start + 12, true)) |
			swarLowerHexBad4(dv.getInt32(start + 16, true)) |
			swarLowerHexBad4(dv.getInt32(start + 20, true)) |
			swarLowerHexBad4(dv.getInt32(start + 24, true)) |
			swarLowerHexBad4(dv.getInt32(start + 28, true))) ===
		0
	);
}

function isLowerHex64Dv(dv: DataView, start: number): boolean {
	return (
		(swarLowerHexBad4(dv.getInt32(start, true)) |
			swarLowerHexBad4(dv.getInt32(start + 4, true)) |
			swarLowerHexBad4(dv.getInt32(start + 8, true)) |
			swarLowerHexBad4(dv.getInt32(start + 12, true)) |
			swarLowerHexBad4(dv.getInt32(start + 16, true)) |
			swarLowerHexBad4(dv.getInt32(start + 20, true)) |
			swarLowerHexBad4(dv.getInt32(start + 24, true)) |
			swarLowerHexBad4(dv.getInt32(start + 28, true)) |
			swarLowerHexBad4(dv.getInt32(start + 32, true)) |
			swarLowerHexBad4(dv.getInt32(start + 36, true)) |
			swarLowerHexBad4(dv.getInt32(start + 40, true)) |
			swarLowerHexBad4(dv.getInt32(start + 44, true)) |
			swarLowerHexBad4(dv.getInt32(start + 48, true)) |
			swarLowerHexBad4(dv.getInt32(start + 52, true)) |
			swarLowerHexBad4(dv.getInt32(start + 56, true)) |
			swarLowerHexBad4(dv.getInt32(start + 60, true))) ===
		0
	);
}

function isValidPacketHashBytes(
	buf: Uint8Array,
	dv: DataView,
	start: number,
	end: number,
	isVideo: boolean,
): boolean {
	if (isVideo) {
		return (
			end - start === 40 &&
			dv.getUint32(start, true) === MURMUR3_0 &&
			dv.getUint32(start + 4, true) === MURMUR3_1 &&
			isLowerHex32Dv(dv, start + 8)
		);
	}
	return (
		end - start === 71 &&
		dv.getUint32(start, true) === SHA256_0 &&
		dv.getUint16(start + 4, true) === SHA256_1 &&
		buf[start + 6] === 58 &&
		isLowerHex64Dv(dv, start + 7)
	);
}

function isSafeJsonAscii(buf: Uint8Array, start: number, end: number): boolean {
	for (let i = start; i < end; i++) {
		const c = buf[i];
		if (c < 0x20 || c > 0x7e || c === 0x22 || c === 0x5c) return false;
	}
	return true;
}

function asciiSlice(buf: Uint8Array, start: number, end: number): string {
	return Buffer.from(buf.buffer, buf.byteOffset + start, end - start).toString(
		"latin1",
	);
}

function checkInspectorLineBound(
	buf: Uint8Array,
	start: number,
	end: number,
): void {
	const byteLen = end - start;
	if (byteLen <= MAX_INSPECTOR_LINE_LENGTH) return;
	if (
		byteLen > MAX_INSPECTOR_LINE_LENGTH * 3 ||
		!hasHighByte(buf, start, end)
	) {
		throw new Error("Recording packet metadata exceeds its bound");
	}
	if (
		UTF8_DECODER.decode(buf.subarray(start, end)).length >
		MAX_INSPECTOR_LINE_LENGTH
	) {
		throw new Error("Recording packet metadata exceeds its bound");
	}
}

function writeTimeFromBytes(
	out: Uint8Array,
	outPos: number,
	src: Uint8Array,
	start: number,
	end: number,
	tb: ParsedTimeBase,
): number {
	if (start < 0 || start >= end)
		throw new Error("Recording packet timestamp is missing");
	let i = start;
	let neg = false;
	if (src[i] === 45) {
		neg = true;
		i++;
		if (i === end) throw new Error("Recording packet timestamp is missing");
	}
	const digitCount = end - i;
	if (digitCount <= 15) {
		let absVal = 0;
		for (; i < end; i++) {
			const d = src[i] - 48;
			if (d < 0 || d > 9)
				throw new Error("Recording packet timestamp is missing");
			absVal = absVal * 10 + d;
		}
		if (absVal === 0) {
			out[outPos] = 48;
			out[outPos + 1] = 47;
			out[outPos + 2] = 49;
			return outPos + 3;
		}
		if (tb.safe && absVal <= tb.maxSafeAbsVal) {
			const g = gcdSafeInt(absVal, tb.den);
			let cursor = outPos;
			if (neg) out[cursor++] = 45;
			cursor = writeSafeIntAscii(out, cursor, (absVal / g) * tb.num);
			out[cursor++] = 47;
			return writeSafeIntAscii(out, cursor, tb.den / g);
		}
	} else {
		for (let j = i; j < end; j++) {
			const d = src[j] - 48;
			if (d < 0 || d > 9)
				throw new Error("Recording packet timestamp is missing");
		}
	}
	const formatted = formatTimeWithBase(asciiSlice(src, start, end), tb);
	let cursor = outPos;
	for (let j = 0; j < formatted.length; j++) {
		out[cursor++] = formatted.charCodeAt(j);
	}
	return cursor;
}

function formatTimeWithBase(
	value: string | undefined,
	tb: ParsedTimeBase,
): string {
	if (!value || !/^-?\d+$/.test(value))
		throw new Error("Recording packet timestamp is missing");
	if (tb.safe) {
		const neg = value.charCodeAt(0) === 45;
		const digitsLen = neg ? value.length - 1 : value.length;
		if (digitsLen <= 15) {
			const absVal = neg ? Number(value.slice(1)) : Number(value);
			if (absVal === 0) return "0/1";
			if (absVal <= tb.maxSafeAbsVal) {
				const g = gcdSafeInt(absVal, tb.den);
				return `${neg ? "-" : ""}${(absVal / g) * tb.num}/${tb.den / g}`;
			}
		}
	}
	const v = BigInt(value);
	if (v === 0n) return "0/1";
	const absV = v < 0n ? -v : v;
	const g = gcdBigInt(absV, tb.denBig);
	return `${(v / g) * tb.numBig}/${tb.denBig / g}`;
}

function time(value: string | undefined, base: string) {
	if (!value || !/^-?\d+$/.test(value))
		throw new Error("Recording packet timestamp is missing");
	return formatTimeWithBase(value, parseTimeBase(base));
}

const positiveInteger = z
	.number()
	.int()
	.positive()
	.max(Number.MAX_SAFE_INTEGER);
const audioTailSchema = z.object({
	packetCount: positiveInteger.optional(),
	durationTicks: positiveInteger,
	timeScale: positiveInteger,
	size: positiveInteger,
	hash: z.string().regex(/^SHA256:[a-f0-9]{64}$/),
});

export async function readRecordingAudioTail(
	path: string,
	signal: AbortSignal,
	countPackets = false,
) {
	try {
		if (!isAbsolute(path))
			throw new RecordingTimingError(
				"Recording audio timing is invalid",
				false,
			);
		let output = "";
		const result = await runInspector(
			process.execPath,
			[
				fileURLToPath(new URL("./recording-audio-timing.ts", import.meta.url)),
				path,
				countPackets ? "count" : "tail",
			],
			signal,
			(line) => {
				output += line;
				if (output.length > 65536)
					throw new Error("Audio timing metadata exceeds its bound");
			},
		);
		const decoded: unknown = JSON.parse(output);
		if (
			result.code === 1 &&
			typeof decoded === "object" &&
			decoded !== null &&
			"error" in decoded &&
			decoded.error === "invalid"
		)
			throw new RecordingTimingError(
				"Recording audio timing is invalid",
				false,
			);
		const parsed = audioTailSchema.safeParse(decoded);
		if (
			result.code !== 0 ||
			result.hasDiagnostics ||
			!parsed.success ||
			(countPackets && parsed.data.packetCount === undefined)
		)
			throw new Error("Recording audio timing response is invalid");
		return {
			...parsed.data,
			duration: time(
				String(parsed.data.durationTicks),
				`1/${parsed.data.timeScale}`,
			),
		};
	} catch (error) {
		if (error instanceof RecordingTimingError) throw error;
		const failure = new RecordingTimingError(
			"Recording audio timing inspection was interrupted",
			true,
		);
		failure.cause = error;
		throw failure;
	}
}

function seconds(rational: string): number {
	const [numerator, denominator] = rational.split("/").map(Number);
	return numerator / denominator;
}

// A compact per-packet record, kept only so a failed proof can say which packet differs.
class PacketLog {
	private capacity = 1024;
	length = 0;
	private pts = new Float64Array(this.capacity);
	private dts = new Float64Array(this.capacity);
	private sizes = new Uint32Array(this.capacity);
	private hashes = new Uint32Array(this.capacity);
	private keyframes = new Uint8Array(this.capacity);

	push(
		pts: string,
		dts: string,
		flags: string | undefined,
		size: string,
		dataHash: string,
	) {
		if (this.length === this.capacity) {
			this.capacity *= 2;
			const grow = <T extends Float64Array | Uint32Array | Uint8Array>(
				array: T,
			) => {
				const next = new (array.constructor as new (length: number) => T)(
					this.capacity,
				);
				next.set(array);
				return next;
			};
			this.pts = grow(this.pts);
			this.dts = grow(this.dts);
			this.sizes = grow(this.sizes);
			this.hashes = grow(this.hashes);
			this.keyframes = grow(this.keyframes);
		}
		this.pts[this.length] = seconds(pts);
		this.dts[this.length] = seconds(dts);
		this.sizes[this.length] = Number(size);
		const digest = dataHash.indexOf(":") + 1;
		this.hashes[this.length] = Number.parseInt(
			dataHash.slice(digest, digest + 8),
			16,
		);
		this.keyframes[this.length] =
			(flags?.includes("K") ? 1 : 0) | (flags?.includes("D") ? 2 : 0);
		this.length++;
	}

	at(index: number) {
		return {
			pts: this.pts[index],
			dts: this.dts[index],
			size: this.sizes[index],
			data: this.hashes[index],
			flags: this.keyframes[index],
		};
	}
}

function firstPacketDifference(source: PacketLog, output: PacketLog) {
	const shared = Math.min(source.length, output.length);
	for (let index = 0; index < shared; index++) {
		const left = source.at(index);
		const right = output.at(index);
		const fields = (Object.keys(left) as (keyof typeof left)[]).filter(
			(key) => left[key] !== right[key],
		);
		if (fields.length === 0) continue;
		const show = (key: keyof typeof left, value: number) =>
			key === "pts" || key === "dts" ? value.toFixed(6) : String(value);
		return `first difference at packet ${index}: ${fields
			.map((key) =>
				key === "data"
					? "data differs"
					: `${key} ${show(key, left[key])} vs ${show(key, right[key])}`,
			)
			.join(", ")}`;
	}
	if (source.length !== output.length)
		return `packet ${shared} exists only in the ${source.length > output.length ? "source" : "output"}`;
	return "packet proof differs, but the compact packet log did not capture the difference";
}

const MISMATCH_EXPLANATION_TIMEOUT_MS = 20_000;

// Packet logs are only collected in this second read, after a mismatch, so passing recordings pay nothing.
async function explainTrackMismatch(
	sourcePath: string,
	outputPath: string,
	kind: "video" | "audio",
	signal: AbortSignal,
): Promise<string> {
	// Bounded so explaining a mismatch cannot run the verification into its deadline and hide the mismatch.
	const explainSignal = AbortSignal.any([
		signal,
		AbortSignal.timeout(MISMATCH_EXPLANATION_TIMEOUT_MS),
	]);
	try {
		const [source, output] = await Promise.all([
			readTrack(sourcePath, kind, explainSignal, true),
			readTrack(outputPath, kind, explainSignal, true),
		]);
		return describeTrackDifference(source, output);
	} catch {
		return "details unavailable";
	}
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function configurationDifferences(
	left: Record<string, unknown>,
	right: Record<string, unknown>,
	path = "",
): string[] {
	const parts: string[] = [];
	const value = (raw: unknown) => {
		const text = JSON.stringify(raw) ?? "none";
		return text.length > 40 ? `${text.slice(0, 37)}...` : text;
	};
	for (const key of new Set([...Object.keys(left), ...Object.keys(right)])) {
		if (JSON.stringify(left[key]) === JSON.stringify(right[key])) continue;
		const [a, b] = [left[key], right[key]];
		if (!path && (isRecord(a) || isRecord(b)))
			parts.push(
				...configurationDifferences(
					isRecord(a) ? a : {},
					isRecord(b) ? b : {},
					`${key}.`,
				),
			);
		else parts.push(`${path}${key} ${value(a)} vs ${value(b)}`);
	}
	return parts;
}

export function describeTrackDifference(
	source: Pick<
		Awaited<ReturnType<typeof readTrack>>,
		"summary" | "log" | "timeBase"
	>,
	output: Pick<
		Awaited<ReturnType<typeof readTrack>>,
		"summary" | "log" | "timeBase"
	>,
): string {
	// Short, specific details go first so many changed tags cannot push them past the length cap.
	const parts: string[] = [];
	if (source.timeBase !== output.timeBase)
		parts.push(`time base ${source.timeBase} vs ${output.timeBase}`);
	if (
		source.summary.packets !== output.summary.packets &&
		source.log &&
		output.log
	)
		parts.push(firstPacketDifference(source.log, output.log));
	if (source.summary.count !== output.summary.count)
		parts.push(`packets ${source.summary.count} vs ${output.summary.count}`);
	if (source.summary.startTime !== output.summary.startTime)
		parts.push(
			`start ${source.summary.startTime} vs ${output.summary.startTime}`,
		);
	parts.push(
		...configurationDifferences(
			source.summary.configuration as Record<string, unknown>,
			output.summary.configuration as Record<string, unknown>,
		),
	);
	return parts.join("; ").slice(0, 400) || "track summaries differ";
}

interface FastChunkState {
	outBuf: Buffer;
	outDv: DataView;
	outPos: number;
	count: number;
	lastEager: boolean;
	lastTailMatches: boolean;
}

function processCanonicalVideoChunk(
	chunk: Buffer,
	chunkDv: DataView,
	initialStart: number,
	initialNewline: number,
	state: FastChunkState,
	hash: ReturnType<typeof createHash>,
	expectedIndexBytes: Buffer,
	canonicalPrefixLen: number,
	tbNum: number,
	tbDen: number,
	tbMaxSafeAbsVal: number,
	minCanonLen: number,
	minFreeSpaceBase: number,
	signal: AbortSignal,
): number {
	const expectedIdxLen = expectedIndexBytes.length;
	const expectedIdx0 = expectedIndexBytes[0];
	let outBuf = state.outBuf;
	let outDv = state.outDv;
	let outPos = state.outPos;
	let count = state.count;
	let lastEager = state.lastEager;
	let start = initialStart;
	let newline = initialNewline;

	while (newline !== -1) {
		if (newline - start > MAX_INSPECTOR_LINE_LENGTH || signal.aborted) {
			break;
		}
		const lineEnd =
			newline > start && chunk[newline - 1] === 13 ? newline - 1 : newline;
		if (
			lineEnd - start < minCanonLen ||
			chunkDv.getUint32(start, true) !== CANON_HEAD_0 ||
			chunkDv.getUint32(start + 4, true) !== CANON_HEAD_1 ||
			chunkDv.getUint32(start + 8, true) !== CANON_HEAD_2 ||
			chunkDv.getUint32(start + 12, true) !== CANON_HEAD_3 ||
			chunkDv.getUint32(start + 16, true) !== CANON_HEAD_4 ||
			(expectedIdxLen === 1
				? chunk[start + 20] !== expectedIdx0
				: !bytesStartsWith(chunk, start + 20, expectedIndexBytes)) ||
			chunkDv.getUint32(start + 20 + expectedIdxLen, true) !== CANON_PTS_0 ||
			chunk[start + 24 + expectedIdxLen] !== 61
		) {
			break;
		}
		let p = start + canonicalPrefixLen;
		let ptsNeg = false;
		let ptsAbs = 0;
		let ptsDigits = 0;
		if (p < lineEnd && chunk[p] === 45) {
			ptsNeg = true;
			p++;
		}
		while (p < lineEnd) {
			const b = chunk[p];
			if (b === 124) break;
			const d = b - 48;
			if (d < 0 || d > 9) {
				ptsDigits = -1;
				break;
			}
			ptsAbs = ptsAbs * 10 + d;
			ptsDigits++;
			p++;
		}
		if (
			ptsDigits <= 0 ||
			ptsDigits > 15 ||
			ptsAbs > tbMaxSafeAbsVal ||
			p + 5 >= lineEnd ||
			chunkDv.getUint32(p, true) !== CANON_DTS_0 ||
			chunk[p + 4] !== 61
		) {
			break;
		}
		p += 5;
		let dtsNeg = false;
		let dtsAbs = 0;
		let dtsDigits = 0;
		if (p < lineEnd && chunk[p] === 45) {
			dtsNeg = true;
			p++;
		}
		while (p < lineEnd) {
			const b = chunk[p];
			if (b === 124) break;
			const d = b - 48;
			if (d < 0 || d > 9) {
				dtsDigits = -1;
				break;
			}
			dtsAbs = dtsAbs * 10 + d;
			dtsDigits++;
			p++;
		}
		if (
			dtsDigits <= 0 ||
			dtsDigits > 15 ||
			dtsAbs > tbMaxSafeAbsVal ||
			p + 10 >= lineEnd ||
			chunkDv.getUint32(p, true) !== CANON_DUR_0 ||
			chunkDv.getUint32(p + 4, true) !== CANON_DUR_1 ||
			chunkDv.getUint16(p + 8, true) !== CANON_DUR_2
		) {
			break;
		}
		p += 10;
		while (p < lineEnd && chunk[p] !== 124) p++;
		if (
			p + 6 >= lineEnd ||
			chunkDv.getUint32(p, true) !== CANON_SIZE_0 ||
			chunkDv.getUint16(p + 4, true) !== CANON_SIZE_1
		) {
			break;
		}
		p += 6;
		const szStart = p;
		if (p >= lineEnd || chunk[p] < 49 || chunk[p] > 57) break;
		p++;
		while (p < lineEnd && chunk[p] >= 48 && chunk[p] <= 57) p++;
		const szEnd = p;
		if (
			p + 7 >= lineEnd ||
			chunkDv.getUint32(p, true) !== CANON_FLAGS_0 ||
			chunkDv.getUint16(p + 4, true) !== CANON_FLAGS_1 ||
			chunk[p + 6] !== 61
		) {
			break;
		}
		p += 7;
		const flStart = p;
		let safeFl = true;
		while (p < lineEnd) {
			const c = chunk[p];
			if (c === 124) break;
			if (c < 0x20 || c > 0x7e || c === 0x22 || c === 0x5c) {
				safeFl = false;
				break;
			}
			p++;
		}
		const flEnd = p;
		if (
			!safeFl ||
			p + 51 !== lineEnd ||
			chunkDv.getUint32(p, true) !== CANON_HASH_0 ||
			chunkDv.getUint32(p + 4, true) !== CANON_HASH_1 ||
			chunkDv.getUint16(p + 8, true) !== CANON_HASH_2 ||
			chunk[p + 10] !== 61
		) {
			break;
		}
		const h = p + 11;
		if (
			chunkDv.getUint32(h, true) !== MURMUR3_0 ||
			chunkDv.getUint32(h + 4, true) !== MURMUR3_1
		) {
			break;
		}
		const h0 = chunkDv.getInt32(h + 8, true);
		const h1 = chunkDv.getInt32(h + 12, true);
		const h2 = chunkDv.getInt32(h + 16, true);
		const h3 = chunkDv.getInt32(h + 20, true);
		const h4 = chunkDv.getInt32(h + 24, true);
		const h5 = chunkDv.getInt32(h + 28, true);
		const h6 = chunkDv.getInt32(h + 32, true);
		const h7 = chunkDv.getInt32(h + 36, true);
		if (
			(swarLowerHexBad4(h0) |
				swarLowerHexBad4(h1) |
				swarLowerHexBad4(h2) |
				swarLowerHexBad4(h3) |
				swarLowerHexBad4(h4) |
				swarLowerHexBad4(h5) |
				swarLowerHexBad4(h6) |
				swarLowerHexBad4(h7)) !==
			0
		) {
			break;
		}
		const needed = minFreeSpaceBase + (szEnd - szStart) + (flEnd - flStart);
		if (outPos + needed > outBuf.length) {
			if (outPos > 0) {
				hash.update(outBuf.subarray(0, outPos));
				outPos = 0;
			}
			if (needed > outBuf.length) {
				outBuf = Buffer.allocUnsafe(needed);
				outDv = new DataView(
					outBuf.buffer,
					outBuf.byteOffset,
					outBuf.byteLength,
				);
			}
		}
		let pos = outPos;
		outDv.setUint32(pos, J_PREFIX_0, true);
		outBuf[pos + 4] = 58;
		pos = writeSafeIntAscii(outBuf, pos + 5, count);
		outDv.setUint32(pos, J_PTS_0, true);
		outDv.setUint32(pos + 4, J_PTS_1, true);
		pos += 8;
		const ptsOutStart = pos;
		if (ptsAbs === 0) {
			outBuf[pos] = 48;
			outBuf[pos + 1] = 47;
			outBuf[pos + 2] = 49;
			pos += 3;
		} else {
			const g = gcdSafeInt(ptsAbs, tbDen);
			if (ptsNeg) outBuf[pos++] = 45;
			pos = writeSafeIntAscii(outBuf, pos, (ptsAbs / g) * tbNum);
			outBuf[pos++] = 47;
			pos = writeSafeIntAscii(outBuf, pos, tbDen / g);
		}
		const ptsOutEnd = pos;
		outDv.setUint32(pos, J_DTS_0, true);
		outDv.setUint32(pos + 4, J_DTS_1, true);
		outBuf[pos + 8] = 34;
		pos += 9;
		if (ptsAbs === dtsAbs && (ptsAbs === 0 || ptsNeg === dtsNeg)) {
			for (let i = ptsOutStart; i < ptsOutEnd; i++) outBuf[pos++] = outBuf[i];
		} else if (dtsAbs === 0) {
			outBuf[pos] = 48;
			outBuf[pos + 1] = 47;
			outBuf[pos + 2] = 49;
			pos += 3;
		} else {
			const g = gcdSafeInt(dtsAbs, tbDen);
			if (dtsNeg) outBuf[pos++] = 45;
			pos = writeSafeIntAscii(outBuf, pos, (dtsAbs / g) * tbNum);
			outBuf[pos++] = 47;
			pos = writeSafeIntAscii(outBuf, pos, tbDen / g);
		}
		outDv.setUint32(pos, J_FLAGS_0, true);
		outDv.setUint32(pos + 4, J_FLAGS_1, true);
		outDv.setUint16(pos + 8, J_FLAGS_2, true);
		outBuf[pos + 10] = 34;
		pos += 11;
		for (let i = flStart; i < flEnd; i++) outBuf[pos++] = chunk[i];
		outDv.setUint32(pos, J_CSF_0, true);
		outDv.setUint32(pos + 4, J_CSF_1, true);
		outDv.setUint32(pos + 8, J_CSF_2, true);
		outDv.setUint32(pos + 12, J_CSF_3, true);
		outDv.setUint32(pos + 16, J_CSF_4, true);
		outBuf[pos + 20] = 34;
		pos += 21;
		for (let i = szStart; i < szEnd; i++) outBuf[pos++] = chunk[i];
		outDv.setUint32(pos, J_STH_0, true);
		outDv.setUint32(pos + 4, J_STH_1, true);
		outDv.setUint32(pos + 8, J_STH_2, true);
		outDv.setUint16(pos + 12, J_STH_3, true);
		outBuf[pos + 14] = 34;
		pos += 15;
		outDv.setUint32(pos, MURMUR3_0, true);
		outDv.setUint32(pos + 4, MURMUR3_1, true);
		outDv.setInt32(pos + 8, h0, true);
		outDv.setInt32(pos + 12, h1, true);
		outDv.setInt32(pos + 16, h2, true);
		outDv.setInt32(pos + 20, h3, true);
		outDv.setInt32(pos + 24, h4, true);
		outDv.setInt32(pos + 28, h5, true);
		outDv.setInt32(pos + 32, h6, true);
		outDv.setInt32(pos + 36, h7, true);
		pos += 40;
		outDv.setUint32(pos, J_END_0, true);
		outPos = pos + 4;
		count++;
		lastEager = true;
		start = newline + 1;
		newline = chunk.indexOf(10, start);
	}

	state.outBuf = outBuf;
	state.outDv = outDv;
	state.outPos = outPos;
	state.count = count;
	state.lastEager = lastEager;
	return start;
}

function processCanonicalAudioChunk(
	chunk: Buffer,
	chunkDv: DataView,
	initialStart: number,
	initialNewline: number,
	state: FastChunkState,
	hash: ReturnType<typeof createHash>,
	expectedIndexBytes: Buffer,
	canonicalPrefixLen: number,
	tbNum: number,
	tbDen: number,
	tbMaxSafeAbsVal: number,
	minCanonLen: number,
	minFreeSpaceBase: number,
	tailSizeBytes: Buffer | undefined,
	tailHashBytes: Buffer | undefined,
	signal: AbortSignal,
): number {
	const expectedIdxLen = expectedIndexBytes.length;
	const expectedIdx0 = expectedIndexBytes[0];
	const hasTail = tailSizeBytes !== undefined && tailHashBytes !== undefined;
	const tailSizeLen = tailSizeBytes ? tailSizeBytes.length : 0;
	const tailSizeByte0 = tailSizeBytes ? tailSizeBytes[0] : -1;
	let outBuf = state.outBuf;
	let outDv = state.outDv;
	let outPos = state.outPos;
	let count = state.count;
	let lastEager = state.lastEager;
	let lastTailMatches = state.lastTailMatches;
	let start = initialStart;
	let newline = initialNewline;

	while (newline !== -1) {
		if (newline - start > MAX_INSPECTOR_LINE_LENGTH || signal.aborted) {
			break;
		}
		const lineEnd =
			newline > start && chunk[newline - 1] === 13 ? newline - 1 : newline;
		if (
			lineEnd - start < minCanonLen ||
			chunkDv.getUint32(start, true) !== CANON_HEAD_0 ||
			chunkDv.getUint32(start + 4, true) !== CANON_HEAD_1 ||
			chunkDv.getUint32(start + 8, true) !== CANON_HEAD_2 ||
			chunkDv.getUint32(start + 12, true) !== CANON_HEAD_3 ||
			chunkDv.getUint32(start + 16, true) !== CANON_HEAD_4 ||
			(expectedIdxLen === 1
				? chunk[start + 20] !== expectedIdx0
				: !bytesStartsWith(chunk, start + 20, expectedIndexBytes)) ||
			chunkDv.getUint32(start + 20 + expectedIdxLen, true) !== CANON_PTS_0 ||
			chunk[start + 24 + expectedIdxLen] !== 61
		) {
			break;
		}
		let p = start + canonicalPrefixLen;
		let ptsNeg = false;
		let ptsAbs = 0;
		let ptsDigits = 0;
		if (p < lineEnd && chunk[p] === 45) {
			ptsNeg = true;
			p++;
		}
		while (p < lineEnd) {
			const b = chunk[p];
			if (b === 124) break;
			const d = b - 48;
			if (d < 0 || d > 9) {
				ptsDigits = -1;
				break;
			}
			ptsAbs = ptsAbs * 10 + d;
			ptsDigits++;
			p++;
		}
		if (
			ptsDigits <= 0 ||
			ptsDigits > 15 ||
			ptsAbs > tbMaxSafeAbsVal ||
			p + 5 >= lineEnd ||
			chunkDv.getUint32(p, true) !== CANON_DTS_0 ||
			chunk[p + 4] !== 61
		) {
			break;
		}
		p += 5;
		let dtsNeg = false;
		let dtsAbs = 0;
		let dtsDigits = 0;
		if (p < lineEnd && chunk[p] === 45) {
			dtsNeg = true;
			p++;
		}
		while (p < lineEnd) {
			const b = chunk[p];
			if (b === 124) break;
			const d = b - 48;
			if (d < 0 || d > 9) {
				dtsDigits = -1;
				break;
			}
			dtsAbs = dtsAbs * 10 + d;
			dtsDigits++;
			p++;
		}
		if (
			dtsDigits <= 0 ||
			dtsDigits > 15 ||
			dtsAbs > tbMaxSafeAbsVal ||
			p + 10 >= lineEnd ||
			chunkDv.getUint32(p, true) !== CANON_DUR_0 ||
			chunkDv.getUint32(p + 4, true) !== CANON_DUR_1 ||
			chunkDv.getUint16(p + 8, true) !== CANON_DUR_2
		) {
			break;
		}
		p += 10;
		while (p < lineEnd && chunk[p] !== 124) p++;
		if (
			p + 6 >= lineEnd ||
			chunkDv.getUint32(p, true) !== CANON_SIZE_0 ||
			chunkDv.getUint16(p + 4, true) !== CANON_SIZE_1
		) {
			break;
		}
		p += 6;
		const szStart = p;
		if (p >= lineEnd || chunk[p] < 49 || chunk[p] > 57) break;
		p++;
		while (p < lineEnd && chunk[p] >= 48 && chunk[p] <= 57) p++;
		const szEnd = p;
		if (
			p + 7 >= lineEnd ||
			chunkDv.getUint32(p, true) !== CANON_FLAGS_0 ||
			chunkDv.getUint16(p + 4, true) !== CANON_FLAGS_1 ||
			chunk[p + 6] !== 61
		) {
			break;
		}
		p += 7;
		const flStart = p;
		let safeFl = true;
		while (p < lineEnd) {
			const c = chunk[p];
			if (c === 124) break;
			if (c < 0x20 || c > 0x7e || c === 0x22 || c === 0x5c) {
				safeFl = false;
				break;
			}
			p++;
		}
		const flEnd = p;
		if (
			!safeFl ||
			p + 82 !== lineEnd ||
			chunkDv.getUint32(p, true) !== CANON_HASH_0 ||
			chunkDv.getUint32(p + 4, true) !== CANON_HASH_1 ||
			chunkDv.getUint16(p + 8, true) !== CANON_HASH_2 ||
			chunk[p + 10] !== 61
		) {
			break;
		}
		const h = p + 11;
		if (
			chunkDv.getUint32(h, true) !== SHA256_0 ||
			chunkDv.getUint16(h + 4, true) !== SHA256_1 ||
			chunk[h + 6] !== 58
		) {
			break;
		}
		const needed = minFreeSpaceBase + (szEnd - szStart) + (flEnd - flStart);
		if (outPos + needed > outBuf.length) {
			if (outPos > 0) {
				hash.update(outBuf.subarray(0, outPos));
				outPos = 0;
			}
			if (needed > outBuf.length) {
				outBuf = Buffer.allocUnsafe(needed);
				outDv = new DataView(
					outBuf.buffer,
					outBuf.byteOffset,
					outBuf.byteLength,
				);
			}
		}
		let pos = outPos;
		outDv.setUint32(pos, J_PREFIX_0, true);
		outBuf[pos + 4] = 58;
		pos = writeSafeIntAscii(outBuf, pos + 5, count);
		outDv.setUint32(pos, J_PTS_0, true);
		outDv.setUint32(pos + 4, J_PTS_1, true);
		pos += 8;
		const ptsOutStart = pos;
		if (ptsAbs === 0) {
			outBuf[pos] = 48;
			outBuf[pos + 1] = 47;
			outBuf[pos + 2] = 49;
			pos += 3;
		} else {
			const g = gcdSafeInt(ptsAbs, tbDen);
			if (ptsNeg) outBuf[pos++] = 45;
			pos = writeSafeIntAscii(outBuf, pos, (ptsAbs / g) * tbNum);
			outBuf[pos++] = 47;
			pos = writeSafeIntAscii(outBuf, pos, tbDen / g);
		}
		const ptsOutEnd = pos;
		outDv.setUint32(pos, J_DTS_0, true);
		outDv.setUint32(pos + 4, J_DTS_1, true);
		outBuf[pos + 8] = 34;
		pos += 9;
		if (ptsAbs === dtsAbs && (ptsAbs === 0 || ptsNeg === dtsNeg)) {
			for (let i = ptsOutStart; i < ptsOutEnd; i++) outBuf[pos++] = outBuf[i];
		} else if (dtsAbs === 0) {
			outBuf[pos] = 48;
			outBuf[pos + 1] = 47;
			outBuf[pos + 2] = 49;
			pos += 3;
		} else {
			const g = gcdSafeInt(dtsAbs, tbDen);
			if (dtsNeg) outBuf[pos++] = 45;
			pos = writeSafeIntAscii(outBuf, pos, (dtsAbs / g) * tbNum);
			outBuf[pos++] = 47;
			pos = writeSafeIntAscii(outBuf, pos, tbDen / g);
		}
		outDv.setUint32(pos, J_FLAGS_0, true);
		outDv.setUint32(pos + 4, J_FLAGS_1, true);
		outDv.setUint16(pos + 8, J_FLAGS_2, true);
		outBuf[pos + 10] = 34;
		pos += 11;
		for (let i = flStart; i < flEnd; i++) outBuf[pos++] = chunk[i];
		outDv.setUint32(pos, J_CSF_0, true);
		outDv.setUint32(pos + 4, J_CSF_1, true);
		outDv.setUint32(pos + 8, J_CSF_2, true);
		outDv.setUint32(pos + 12, J_CSF_3, true);
		outDv.setUint32(pos + 16, J_CSF_4, true);
		outBuf[pos + 20] = 34;
		pos += 21;
		for (let i = szStart; i < szEnd; i++) outBuf[pos++] = chunk[i];
		outDv.setUint32(pos, J_STH_0, true);
		outDv.setUint32(pos + 4, J_STH_1, true);
		outDv.setUint32(pos + 8, J_STH_2, true);
		outDv.setUint16(pos + 12, J_STH_3, true);
		outBuf[pos + 14] = 34;
		pos += 15;
		outDv.setUint32(pos, SHA256_0, true);
		outDv.setUint16(pos + 4, SHA256_1, true);
		outBuf[pos + 6] = 58;
		pos += 7;
		let bad = 0;
		for (let k = 0; k < 64; k += 16) {
			const w0 = chunkDv.getInt32(h + 7 + k, true);
			const w1 = chunkDv.getInt32(h + 11 + k, true);
			const w2 = chunkDv.getInt32(h + 15 + k, true);
			const w3 = chunkDv.getInt32(h + 19 + k, true);
			bad |=
				swarLowerHexBad4(w0) |
				swarLowerHexBad4(w1) |
				swarLowerHexBad4(w2) |
				swarLowerHexBad4(w3);
			outDv.setInt32(pos + k, w0, true);
			outDv.setInt32(pos + k + 4, w1, true);
			outDv.setInt32(pos + k + 8, w2, true);
			outDv.setInt32(pos + k + 12, w3, true);
		}
		if (bad !== 0) break;
		pos += 64;
		outDv.setUint32(pos, J_END_0, true);
		outPos = pos + 4;
		count++;
		lastEager = true;
		if (hasTail) {
			lastTailMatches =
				szEnd - szStart === tailSizeLen &&
				chunk[szStart] === tailSizeByte0 &&
				bytesEqualFixed(chunk, szStart, szEnd, tailSizeBytes) &&
				bytesEqualFixed(chunk, h, lineEnd, tailHashBytes);
		}
		start = newline + 1;
		newline = chunk.indexOf(10, start);
	}

	state.outBuf = outBuf;
	state.outDv = outDv;
	state.outPos = outPos;
	state.count = count;
	state.lastEager = lastEager;
	state.lastTailMatches = lastTailMatches;
	return start;
}

export interface TrackPacketStreamOptions {
	index: number;
	kind: "video" | "audio";
	timeBase: string;
	codecName?: unknown;
	sampleRate?: unknown;
	tail?: { size: number; hash: string };
	keepLog?: boolean;
	signal: AbortSignal;
}

function createPacketProofReader(options: TrackPacketStreamOptions) {
	const tb = parseTimeBase(options.timeBase);
	const isVideo = options.kind === "video";
	const packetHashPattern = isVideo
		? /^murmur3:[a-f0-9]{32}$/
		: /^SHA256:[a-f0-9]{64}$/;
	const expectedIndexBytes = Buffer.from(String(options.index), "ascii");
	const canonicalPrefixLen = 25 + expectedIndexBytes.length;
	const expectedHashLen = isVideo ? 40 : 71;
	const tailSizeBytes = options.tail
		? Buffer.from(String(options.tail.size), "ascii")
		: undefined;
	const tailSizeLen = tailSizeBytes ? tailSizeBytes.length : 0;
	const tailSizeByte0 = tailSizeBytes ? tailSizeBytes[0] : -1;
	const tailHashBytes = options.tail
		? Buffer.from(options.tail.hash, "ascii")
		: undefined;
	const hasTail = tailSizeBytes !== undefined && tailHashBytes !== undefined;
	const sampleRateStr =
		typeof options.sampleRate === "string" ? options.sampleRate : undefined;
	const hasPositiveSampleRate =
		sampleRateStr !== undefined && /^[1-9]\d*$/.test(sampleRateStr);
	const sampleRateTb = hasPositiveSampleRate
		? parseTimeBase(`1/${sampleRateStr}`)
		: undefined;
	const hasNonNegSampleRate =
		sampleRateStr !== undefined && /^\d+$/.test(sampleRateStr);
	const maxTimeExpand = tb.numCharLen + tb.denCharLen + 4;

	const hash = createHash("sha256");
	const log = options.keepLog ? new PacketLog() : undefined;
	let outBuf: Buffer = Buffer.allocUnsafe(HASH_BATCH_CAPACITY);
	let outDv: DataView = new DataView(
		outBuf.buffer,
		outBuf.byteOffset,
		outBuf.byteLength,
	);
	let outPos = 0;
	let count = 0;

	let carryBuf = Buffer.allocUnsafe(512);
	let hasPendingFast = false;
	let pendingBuf: Buffer = carryBuf;
	let pendingPtsStart = -1;
	let pendingPtsEnd = -1;
	let pendingDtsStart = -1;
	let pendingDtsEnd = -1;
	let pendingSizeStart = -1;
	let pendingSizeEnd = -1;
	let pendingHashStart = -1;
	let pendingHashEnd = -1;
	let pendingFlagsStart = -1;
	let pendingFlagsEnd = -1;
	let pendingSizeBeforeHash = true;
	let pendingFallback: Record<string, string> | undefined;
	let lastPacketWasEager = false;
	let lastTailMatches = false;

	let pendingLineBuf = Buffer.allocUnsafe(4096);
	let pendingLineDv = new DataView(
		pendingLineBuf.buffer,
		pendingLineBuf.byteOffset,
		pendingLineBuf.byteLength,
	);
	let pendingLineLen = 0;

	const flushHash = () => {
		if (outPos > 0) {
			hash.update(outBuf.subarray(0, outPos));
			outPos = 0;
		}
	};

	const ensureHashSpace = (needed: number) => {
		if (outPos + needed > outBuf.length) {
			flushHash();
			if (needed > outBuf.length) {
				outBuf = Buffer.allocUnsafe(needed);
				outDv = new DataView(
					outBuf.buffer,
					outBuf.byteOffset,
					outBuf.byteLength,
				);
			}
		}
	};

	const copyPendingFastToCarry = () => {
		if (!hasPendingFast || pendingBuf === carryBuf) return;
		const ptsLen = pendingPtsStart >= 0 ? pendingPtsEnd - pendingPtsStart : 0;
		const dtsLen = pendingDtsStart >= 0 ? pendingDtsEnd - pendingDtsStart : 0;
		const sizeLen = pendingSizeEnd - pendingSizeStart;
		const hashLen = pendingHashEnd - pendingHashStart;
		const flagsLen =
			pendingFlagsStart >= 0 ? pendingFlagsEnd - pendingFlagsStart : 0;
		const total = ptsLen + dtsLen + sizeLen + hashLen + flagsLen;
		if (total > carryBuf.length) {
			carryBuf = Buffer.allocUnsafe(Math.max(total, carryBuf.length * 2));
		}
		let offset = 0;
		if (pendingPtsStart >= 0) {
			carryBuf.set(pendingBuf.subarray(pendingPtsStart, pendingPtsEnd), offset);
			pendingPtsStart = offset;
			offset += ptsLen;
			pendingPtsEnd = offset;
		}
		if (pendingDtsStart >= 0) {
			carryBuf.set(pendingBuf.subarray(pendingDtsStart, pendingDtsEnd), offset);
			pendingDtsStart = offset;
			offset += dtsLen;
			pendingDtsEnd = offset;
		}
		carryBuf.set(pendingBuf.subarray(pendingSizeStart, pendingSizeEnd), offset);
		pendingSizeStart = offset;
		offset += sizeLen;
		pendingSizeEnd = offset;
		carryBuf.set(pendingBuf.subarray(pendingHashStart, pendingHashEnd), offset);
		pendingHashStart = offset;
		offset += hashLen;
		pendingHashEnd = offset;
		if (pendingFlagsStart >= 0) {
			carryBuf.set(
				pendingBuf.subarray(pendingFlagsStart, pendingFlagsEnd),
				offset,
			);
			pendingFlagsStart = offset;
			offset += flagsLen;
			pendingFlagsEnd = offset;
		}
		pendingBuf = carryBuf;
	};

	const commitPendingFast = (isLast: boolean) => {
		if (
			isLast &&
			tailSizeBytes &&
			tailHashBytes &&
			(!bytesEqualFixed(
				pendingBuf,
				pendingSizeStart,
				pendingSizeEnd,
				tailSizeBytes,
			) ||
				!bytesEqualFixed(
					pendingBuf,
					pendingHashStart,
					pendingHashEnd,
					tailHashBytes,
				))
		) {
			throw new Error(
				"Recording audio tail does not match its packet inventory",
			);
		}
		const ptsLen = pendingPtsStart >= 0 ? pendingPtsEnd - pendingPtsStart : 0;
		const dtsLen = pendingDtsStart >= 0 ? pendingDtsEnd - pendingDtsStart : 0;
		const flagsLen =
			pendingFlagsStart >= 0 ? pendingFlagsEnd - pendingFlagsStart : 0;
		const sizeLen = pendingSizeEnd - pendingSizeStart;
		const hashLen = pendingHashEnd - pendingHashStart;
		const needed =
			110 + ptsLen + dtsLen + maxTimeExpand * 2 + flagsLen + sizeLen + hashLen;
		if (outPos + needed > outBuf.length) {
			ensureHashSpace(needed);
		}

		let pos = outPos;
		outDv.setUint32(pos, J_PREFIX_0, true);
		outBuf[pos + 4] = 58;
		pos = writeSafeIntAscii(outBuf, pos + 5, count);
		outDv.setUint32(pos, J_PTS_0, true);
		outDv.setUint32(pos + 4, J_PTS_1, true);
		pos += 8;
		const ptsOutStart = pos;
		pos = writeTimeFromBytes(
			outBuf,
			pos,
			pendingBuf,
			pendingPtsStart,
			pendingPtsEnd,
			tb,
		);
		const ptsOutEnd = pos;
		outDv.setUint32(pos, J_DTS_0, true);
		outDv.setUint32(pos + 4, J_DTS_1, true);
		outBuf[pos + 8] = 34;
		pos += 9;
		const dtsOutStart = pos;
		if (
			pendingDtsStart >= 0 &&
			bytesEqualSlice(
				pendingBuf,
				pendingPtsStart,
				pendingPtsEnd,
				pendingBuf,
				pendingDtsStart,
				pendingDtsEnd,
			)
		) {
			for (let i = ptsOutStart; i < ptsOutEnd; i++) {
				outBuf[pos++] = outBuf[i];
			}
		} else {
			pos = writeTimeFromBytes(
				outBuf,
				pos,
				pendingBuf,
				pendingDtsStart,
				pendingDtsEnd,
				tb,
			);
		}
		const dtsOutEnd = pos;
		if (pendingFlagsStart >= 0) {
			outDv.setUint32(pos, J_FLAGS_0, true);
			outDv.setUint32(pos + 4, J_FLAGS_1, true);
			outDv.setUint16(pos + 8, J_FLAGS_2, true);
			outBuf[pos + 10] = 34;
			pos = writeSliceBytes(
				outBuf,
				pos + 11,
				pendingBuf,
				pendingFlagsStart,
				pendingFlagsEnd,
			);
		}
		if (pendingSizeBeforeHash) {
			outDv.setUint32(pos, J_CSF_0, true);
			outDv.setUint32(pos + 4, J_CSF_1, true);
			outDv.setUint32(pos + 8, J_CSF_2, true);
			outDv.setUint32(pos + 12, J_CSF_3, true);
			outDv.setUint32(pos + 16, J_CSF_4, true);
			outBuf[pos + 20] = 34;
			pos = writeSliceBytes(
				outBuf,
				pos + 21,
				pendingBuf,
				pendingSizeStart,
				pendingSizeEnd,
			);
			outDv.setUint32(pos, J_STH_0, true);
			outDv.setUint32(pos + 4, J_STH_1, true);
			outDv.setUint32(pos + 8, J_STH_2, true);
			outDv.setUint16(pos + 12, J_STH_3, true);
			outBuf[pos + 14] = 34;
			pos = writeSliceBytes(
				outBuf,
				pos + 15,
				pendingBuf,
				pendingHashStart,
				pendingHashEnd,
			);
		} else {
			pos = writeFixedBytes(outBuf, pos, JSON_MID_CONTENT_HASH_FIRST);
			pos = writeSliceBytes(
				outBuf,
				pos,
				pendingBuf,
				pendingHashStart,
				pendingHashEnd,
			);
			pos = writeFixedBytes(outBuf, pos, JSON_MID_HASH_TO_SIZE);
			pos = writeSliceBytes(
				outBuf,
				pos,
				pendingBuf,
				pendingSizeStart,
				pendingSizeEnd,
			);
		}
		outDv.setUint32(pos, J_END_0, true);
		pos += 4;
		if (log) {
			log.push(
				asciiSlice(outBuf, ptsOutStart, ptsOutEnd),
				asciiSlice(outBuf, dtsOutStart, dtsOutEnd),
				pendingFlagsStart >= 0
					? asciiSlice(pendingBuf, pendingFlagsStart, pendingFlagsEnd)
					: undefined,
				asciiSlice(pendingBuf, pendingSizeStart, pendingSizeEnd),
				asciiSlice(pendingBuf, pendingHashStart, pendingHashEnd),
			);
		}
		outPos = pos;
		count++;
		hasPendingFast = false;
	};

	const commitFallbackPacket = (
		fields: Record<string, string>,
		nextDts?: string,
	) => {
		let {
			stream_index: _index,
			pts,
			dts,
			duration,
			flags,
			...content
		} = fields;
		const skipSamples =
			options.kind === "audio"
				? Object.entries(content).find(
						([key]) => key === "skip_samples" || key.endsWith(":skip_samples"),
					)?.[1]
				: undefined;
		// FFmpeg can omit only the fully skipped first AAC packet's duration in fragmented MP4.
		if (
			duration === "N/A" &&
			count === 0 &&
			options.kind === "audio" &&
			options.codecName === "aac" &&
			pts === dts &&
			/^-?\d+$/.test(dts ?? "") &&
			typeof nextDts === "string" &&
			/^-?\d+$/.test(nextDts) &&
			/^[1-9]\d*$/.test(skipSamples ?? "") &&
			sampleRateTb
		) {
			const inferred = String(BigInt(nextDts) - BigInt(dts));
			if (
				formatTimeWithBase(skipSamples, sampleRateTb) ===
				formatTimeWithBase(inferred, tb)
			) {
				duration = inferred;
			}
		}
		// MP4 can mark an AAC priming packet discardable while retaining identical skip-sample metadata.
		const packetFlags =
			options.kind === "audio" &&
			hasNonNegSampleRate &&
			Object.entries(content).some(
				([key, value]) =>
					(key === "skip_samples" || key.endsWith(":skip_samples")) &&
					/^\d+$/.test(value) &&
					(sampleRateTb
						? formatTimeWithBase(value, sampleRateTb)
						: time(value, `1/${sampleRateStr}`)) ===
						formatTimeWithBase(duration, tb),
			)
				? flags?.replaceAll("D", "_")
				: flags;
		// FFmpeg 7 can replace a fragmented AAC tail's stored duration with its nominal frame duration.
		if (
			options.tail &&
			nextDts === undefined &&
			(String(options.tail.size) !== content.size ||
				options.tail.hash !== content.data_hash)
		) {
			throw new Error(
				"Recording audio tail does not match its packet inventory",
			);
		}
		const ptsTime = formatTimeWithBase(pts, tb);
		const dtsTime = pts === dts ? ptsTime : formatTimeWithBase(dts, tb);
		log?.push(
			ptsTime,
			dtsTime,
			packetFlags,
			content.size ?? "0",
			content.data_hash ?? "",
		);
		// Interior timing is bound by PTS/DTS; stored terminal durations are compared separately.
		flushHash();
		hash.update(
			`${JSON.stringify({
				n: count++,
				pts: ptsTime,
				dts: dtsTime,
				flags: packetFlags,
				content,
			})}\n`,
		);
	};

	const processFallbackLine = (line: string) => {
		if (!line.startsWith("packet|"))
			throw new Error("Unexpected recording packet metadata");
		const fields = Object.fromEntries(
			line
				.slice(7)
				.split("|")
				.map((field) => {
					const separator = field.indexOf("=");
					if (separator < 1)
						throw new Error("Invalid recording packet metadata");
					return [field.slice(0, separator), field.slice(separator + 1)];
				}),
		);
		if (
			Number(fields.stream_index) !== options.index ||
			!/^[1-9]\d*$/.test(fields.size ?? "") ||
			!packetHashPattern.test(fields.data_hash ?? "")
		) {
			throw new Error("Recording packet content is incomplete");
		}
		if (pendingFallback !== undefined) {
			commitFallbackPacket(pendingFallback, fields.dts);
			pendingFallback = undefined;
		} else if (hasPendingFast) {
			commitPendingFast(false);
		}
		pendingFallback = fields;
		lastPacketWasEager = false;
	};

	const processLineBytes = (
		buf: Buffer,
		dv: DataView,
		lineStart: number,
		lineEnd: number,
		mustCarry: boolean,
	) => {
		if (
			lineEnd - lineStart < 7 ||
			buf[lineStart] !== 112 ||
			!bytesStartsWith(buf, lineStart, PACKET_PREFIX)
		) {
			throw new Error("Unexpected recording packet metadata");
		}
		let seen = 0;
		let streamIndexStart = -1;
		let streamIndexEnd = -1;
		let ptsStart = -1;
		let ptsEnd = -1;
		let dtsStart = -1;
		let dtsEnd = -1;
		let sizeStart = -1;
		let sizeEnd = -1;
		let flagsStart = -1;
		let flagsEnd = -1;
		let hashStart = -1;
		let hashEnd = -1;
		let sizeBeforeHash = true;
		let fallback = false;

		let pos = lineStart + 7;
		while (true) {
			let eq = -1;
			let fieldEnd = pos;
			while (fieldEnd < lineEnd) {
				const c = buf[fieldEnd];
				if (c === 124) break;
				if (c === 61 && eq === -1) eq = fieldEnd;
				fieldEnd++;
			}
			if (eq <= pos) {
				throw new Error("Invalid recording packet metadata");
			}
			const keyLen = eq - pos;
			const valStart = eq + 1;
			let bit = 0;
			switch (keyLen) {
				case 3:
					if (
						buf[pos] === 112 &&
						buf[pos + 1] === 116 &&
						buf[pos + 2] === 115
					) {
						bit = 2;
						ptsStart = valStart;
						ptsEnd = fieldEnd;
					} else if (
						buf[pos] === 100 &&
						buf[pos + 1] === 116 &&
						buf[pos + 2] === 115
					) {
						bit = 4;
						dtsStart = valStart;
						dtsEnd = fieldEnd;
					} else {
						fallback = true;
					}
					break;
				case 4:
					if (
						buf[pos] === 115 &&
						buf[pos + 1] === 105 &&
						buf[pos + 2] === 122 &&
						buf[pos + 3] === 101
					) {
						bit = 16;
						sizeStart = valStart;
						sizeEnd = fieldEnd;
						sizeBeforeHash = (seen & 64) === 0;
					} else {
						fallback = true;
					}
					break;
				case 5:
					if (
						bytesEqualFixed(buf, pos, eq, KEY_FLAGS) &&
						isSafeJsonAscii(buf, valStart, fieldEnd)
					) {
						bit = 32;
						flagsStart = valStart;
						flagsEnd = fieldEnd;
					} else {
						fallback = true;
					}
					break;
				case 8:
					if (bytesEqualFixed(buf, pos, eq, KEY_DURATION)) {
						bit = 8;
					} else {
						fallback = true;
					}
					break;
				case 9:
					if (bytesEqualFixed(buf, pos, eq, KEY_DATA_HASH)) {
						bit = 64;
						hashStart = valStart;
						hashEnd = fieldEnd;
					} else {
						fallback = true;
					}
					break;
				case 12:
					if (bytesEqualFixed(buf, pos, eq, KEY_STREAM_INDEX)) {
						bit = 1;
						streamIndexStart = valStart;
						streamIndexEnd = fieldEnd;
					} else {
						fallback = true;
					}
					break;
				default:
					fallback = true;
					break;
			}
			if (fallback || (seen & bit) !== 0) {
				fallback = true;
				break;
			}
			seen |= bit;
			if (fieldEnd === lineEnd) break;
			pos = fieldEnd + 1;
		}

		if (fallback) {
			processFallbackLine(
				UTF8_DECODER.decode(buf.subarray(lineStart, lineEnd)),
			);
			return;
		}

		let streamIndexMatched = false;
		if (streamIndexStart >= 0) {
			if (
				bytesEqualFixed(
					buf,
					streamIndexStart,
					streamIndexEnd,
					expectedIndexBytes,
				)
			) {
				streamIndexMatched = true;
			} else if (
				!isSimpleCanonicalNonNegInt(buf, streamIndexStart, streamIndexEnd)
			) {
				streamIndexMatched =
					Number(
						UTF8_DECODER.decode(buf.subarray(streamIndexStart, streamIndexEnd)),
					) === options.index;
			}
		}
		if (
			!streamIndexMatched ||
			sizeStart < 0 ||
			!isValidPositiveSizeBytes(buf, sizeStart, sizeEnd) ||
			hashStart < 0 ||
			!isValidPacketHashBytes(buf, dv, hashStart, hashEnd, isVideo)
		) {
			throw new Error("Recording packet content is incomplete");
		}

		if (pendingFallback !== undefined) {
			const nextDts =
				dtsStart >= 0
					? UTF8_DECODER.decode(buf.subarray(dtsStart, dtsEnd))
					: undefined;
			commitFallbackPacket(pendingFallback, nextDts);
			pendingFallback = undefined;
		} else if (hasPendingFast) {
			commitPendingFast(false);
		}

		hasPendingFast = true;
		pendingBuf = buf;
		pendingPtsStart = ptsStart;
		pendingPtsEnd = ptsEnd;
		pendingDtsStart = dtsStart;
		pendingDtsEnd = dtsEnd;
		pendingSizeStart = sizeStart;
		pendingSizeEnd = sizeEnd;
		pendingHashStart = hashStart;
		pendingHashEnd = hashEnd;
		pendingFlagsStart = flagsStart;
		pendingFlagsEnd = flagsEnd;
		pendingSizeBeforeHash = sizeBeforeHash;
		if (
			!log &&
			isValidSignedIntBytes(buf, ptsStart, ptsEnd) &&
			isValidSignedIntBytes(buf, dtsStart, dtsEnd)
		) {
			commitPendingFast(false);
			lastPacketWasEager = true;
			if (hasTail) {
				lastTailMatches =
					sizeEnd - sizeStart === tailSizeLen &&
					buf[sizeStart] === tailSizeByte0 &&
					bytesEqualFixed(buf, sizeStart, sizeEnd, tailSizeBytes) &&
					bytesEqualFixed(buf, hashStart, hashEnd, tailHashBytes);
			}
		} else {
			lastPacketWasEager = false;
			if (mustCarry) copyPendingFastToCarry();
		}
	};

	const appendPendingLine = (
		src: Uint8Array,
		start: number,
		end: number,
		checkBound: boolean,
	) => {
		const addLen = end - start;
		if (addLen === 0) return;
		const nextLen = pendingLineLen + addLen;
		if (nextLen > MAX_INSPECTOR_LINE_LENGTH * 3) {
			throw new Error("Recording packet metadata exceeds its bound");
		}
		if (nextLen > pendingLineBuf.length) {
			const nextBuf = Buffer.allocUnsafe(
				Math.min(
					MAX_INSPECTOR_LINE_LENGTH * 3,
					Math.max(nextLen, pendingLineBuf.length * 2),
				),
			);
			if (pendingLineLen > 0) {
				nextBuf.set(pendingLineBuf.subarray(0, pendingLineLen), 0);
			}
			pendingLineBuf = nextBuf;
			pendingLineDv = new DataView(
				pendingLineBuf.buffer,
				pendingLineBuf.byteOffset,
				pendingLineBuf.byteLength,
			);
		}
		pendingLineBuf.set(src.subarray(start, end), pendingLineLen);
		pendingLineLen = nextLen;
		if (checkBound && pendingLineLen > MAX_INSPECTOR_LINE_LENGTH) {
			if (!hasHighByte(pendingLineBuf, 0, pendingLineLen)) {
				throw new Error("Recording packet metadata exceeds its bound");
			}
			if (
				new TextDecoder("utf-8", { ignoreBOM: true }).decode(
					pendingLineBuf.subarray(0, pendingLineLen),
					{
						stream: true,
					},
				).length > MAX_INSPECTOR_LINE_LENGTH
			) {
				throw new Error("Recording packet metadata exceeds its bound");
			}
		}
	};

	const tbSafe = tb.safe;
	const tbNum = tb.num;
	const tbDen = tb.den;
	const tbMaxSafeAbsVal = tb.maxSafeAbsVal;
	const minCanonLen = canonicalPrefixLen + expectedHashLen + 36;
	const minFreeSpaceBase = 200 + expectedHashLen + tb.denCharLen * 2;
	const fastState: FastChunkState = {
		outBuf,
		outDv,
		outPos: 0,
		count: 0,
		lastEager: false,
		lastTailMatches: false,
	};

	const consumeChunks = async (chunks: AsyncIterable<unknown>) => {
		const signal = options.signal;
		for await (const rawChunk of chunks) {
			if (!(rawChunk instanceof Uint8Array)) {
				throw new Error("Recording packet metadata is invalid");
			}
			if (rawChunk.byteLength === 0) continue;
			const chunk = Buffer.isBuffer(rawChunk)
				? rawChunk
				: Buffer.from(
						rawChunk.buffer,
						rawChunk.byteOffset,
						rawChunk.byteLength,
					);
			const chunkDv = new DataView(
				chunk.buffer,
				chunk.byteOffset,
				chunk.byteLength,
			);
			let start = 0;
			let newline = chunk.indexOf(10);
			if (newline === -1) {
				appendPendingLine(chunk, 0, chunk.byteLength, true);
				continue;
			}
			if (pendingLineLen > 0) {
				if (newline > 0) {
					appendPendingLine(chunk, 0, newline, false);
				}
				if (pendingLineLen > MAX_INSPECTOR_LINE_LENGTH) {
					checkInspectorLineBound(pendingLineBuf, 0, pendingLineLen);
				}
				if (signal.aborted) signal.throwIfAborted();
				const lineEnd =
					pendingLineBuf[pendingLineLen - 1] === 13
						? pendingLineLen - 1
						: pendingLineLen;
				pendingLineLen = 0;
				processLineBytes(pendingLineBuf, pendingLineDv, 0, lineEnd, true);
				start = newline + 1;
				newline = chunk.indexOf(10, start);
			}
			while (newline !== -1) {
				if (
					!log &&
					tbSafe &&
					pendingFallback === undefined &&
					!hasPendingFast
				) {
					fastState.outBuf = outBuf;
					fastState.outDv = outDv;
					fastState.outPos = outPos;
					fastState.count = count;
					fastState.lastEager = lastPacketWasEager;
					fastState.lastTailMatches = lastTailMatches;
					start = isVideo
						? processCanonicalVideoChunk(
								chunk,
								chunkDv,
								start,
								newline,
								fastState,
								hash,
								expectedIndexBytes,
								canonicalPrefixLen,
								tbNum,
								tbDen,
								tbMaxSafeAbsVal,
								minCanonLen,
								minFreeSpaceBase,
								signal,
							)
						: processCanonicalAudioChunk(
								chunk,
								chunkDv,
								start,
								newline,
								fastState,
								hash,
								expectedIndexBytes,
								canonicalPrefixLen,
								tbNum,
								tbDen,
								tbMaxSafeAbsVal,
								minCanonLen,
								minFreeSpaceBase,
								tailSizeBytes,
								tailHashBytes,
								signal,
							);
					outBuf = fastState.outBuf;
					outDv = fastState.outDv;
					outPos = fastState.outPos;
					count = fastState.count;
					lastPacketWasEager = fastState.lastEager;
					lastTailMatches = fastState.lastTailMatches;
					newline = chunk.indexOf(10, start);
					if (newline === -1) break;
				}
				if (newline - start > MAX_INSPECTOR_LINE_LENGTH) {
					checkInspectorLineBound(chunk, start, newline);
				}
				if (signal.aborted) signal.throwIfAborted();
				const lineEnd =
					newline > start && chunk[newline - 1] === 13 ? newline - 1 : newline;
				processLineBytes(chunk, chunkDv, start, lineEnd, false);
				start = newline + 1;
				newline = chunk.indexOf(10, start);
			}
			if (hasPendingFast && pendingBuf === chunk) {
				copyPendingFastToCarry();
			}
			if (start < chunk.byteLength) {
				appendPendingLine(chunk, start, chunk.byteLength, true);
			}
		}
		if (pendingLineLen > 0) {
			const end = pendingLineLen;
			pendingLineLen = 0;
			processLineBytes(pendingLineBuf, pendingLineDv, 0, end, true);
		}
	};

	const finalize = () => {
		if (pendingFallback !== undefined) {
			commitFallbackPacket(pendingFallback, undefined);
			pendingFallback = undefined;
		} else if (hasPendingFast) {
			commitPendingFast(true);
		} else if (lastPacketWasEager && hasTail && !lastTailMatches) {
			throw new Error(
				"Recording audio tail does not match its packet inventory",
			);
		}
		flushHash();
		if (!count) throw new Error("Recording stream contains no packets");
		return {
			count,
			packets: hash.digest("hex"),
			log,
		};
	};

	return { consumeChunks, finalize };
}

export async function readTrackPacketsFromStream(
	chunks: AsyncIterable<Uint8Array>,
	options: TrackPacketStreamOptions,
) {
	const reader = createPacketProofReader(options);
	await reader.consumeChunks(chunks);
	return reader.finalize();
}

async function readTrack(
	path: string,
	kind: "video" | "audio",
	signal: AbortSignal,
	keepLog = false,
) {
	if (!isAbsolute(path) || !(await lstat(path)).isFile())
		throw new Error("Recording packet proof requires local regular files");
	const selection = kind === "video" ? "v" : "a";
	let metadata = "";
	await probe(
		path,
		[
			"-select_streams",
			selection,
			"-show_streams",
			"-show_data_hash",
			"sha256",
			"-show_entries",
			`stream=${STREAM_FIELDS}:stream_side_data`,
			"-of",
			"json",
		],
		signal,
		(line) => {
			metadata += line;
			if (metadata.length > 65536)
				throw new Error("Recording stream metadata exceeds its bound");
		},
	);
	const parsed: unknown = JSON.parse(metadata);
	if (
		!parsed ||
		typeof parsed !== "object" ||
		!("streams" in parsed) ||
		!Array.isArray(parsed.streams) ||
		parsed.streams.length !== 1
	)
		throw new Error("Recording stream selection is ambiguous");
	const stream = parsed.streams[0] as PacketStream;
	if (
		stream.codec_type !== kind ||
		typeof stream.time_base !== "string" ||
		!Number.isSafeInteger(stream.index) ||
		typeof stream.extradata_hash !== "string" ||
		!/^SHA256:[a-f0-9]{64}$/.test(stream.extradata_hash)
	)
		throw new Error("Recording codec configuration is incomplete");
	const { index, time_base: base, start_pts: startPts, tags, ...rest } = stream;
	// Remuxing a fragmented source into a regular MP4 drops its track creation_time, which is
	// container metadata rather than anything in the encoded stream.
	const { creation_time: _creationTime, ...keptTags } =
		tags && typeof tags === "object" ? (tags as Record<string, unknown>) : {};
	const start = time(String(startPts), base);
	const configuration = {
		...rest,
		...(Object.keys(keptTags).length > 0 ? { tags: keptTags } : {}),
		start,
	};
	const [startNumerator, startDenominator] = start.split("/").map(Number);
	const startTime = startNumerator / startDenominator;
	if (!Number.isFinite(startTime))
		throw new Error("Recording start time is invalid");
	const tail =
		kind === "audio" ? await readRecordingAudioTail(path, signal) : undefined;
	// Source and output packets are hashed by the same ffprobe and only compared with each other, to catch a
	// remux that changed a packet; FFmpeg's SHA-256 made this read the slowest part of verifying a long video.
	// Audio keeps SHA-256 because its tail is checked against a hash computed outside ffprobe.
	const packetHashName = kind === "video" ? "murmur3" : "sha256";
	const reader = createPacketProofReader({
		index,
		kind,
		timeBase: base,
		codecName: stream.codec_name,
		sampleRate: stream.sample_rate,
		tail,
		keepLog,
		signal,
	});
	const result = await runInspectorProcess(
		"ffprobe",
		[
			"-v",
			"error",
			"-err_detect",
			"explode",
			"-protocol_whitelist",
			"file",
			"-select_streams",
			selection,
			"-show_packets",
			"-show_data_hash",
			packetHashName,
			"-show_entries",
			"packet=stream_index,pts,dts,duration,size,flags,data_hash:packet_side_data",
			"-of",
			"compact",
			path,
		],
		signal,
		null,
		(stdout) => reader.consumeChunks(stdout),
	);
	if (result.code !== 0 || result.hasDiagnostics)
		throw new Error("Recording packet inspection failed");
	const { count, packets, log } = reader.finalize();
	return {
		summary: {
			configuration,
			count,
			packets,
			startTime,
			tail,
		},
		log,
		timeBase: base,
	};
}

export async function proveRecordingPackets(
	videoPath: string,
	audioPath: string | null,
	outputPath: string,
	signal: AbortSignal,
) {
	const paths = [
		...new Set([videoPath, ...(audioPath ? [audioPath] : []), outputPath]),
	];
	const before = await Promise.all(
		paths.map((path) => lstat(path, { bigint: true })),
	);
	// Every read below is independent and the files are pinned by `before`, so
	// run them together and still check their results in the original order.
	const reads = new AbortController();
	const readSignal = AbortSignal.any([signal, reads.signal]);
	const settled = <T>(promise: Promise<T>) => {
		promise.catch(() => {});
		return promise;
	};
	const timingOptions = { abortSignal: readSignal, timeoutMs: 45 * 60_000 };
	const sourceTimingRead = settled(
		readRecordingVideoTiming(videoPath, timingOptions),
	);
	const sourceVideoRead = settled(readTrack(videoPath, "video", readSignal));
	const outputVideoRead = settled(readTrack(outputPath, "video", readSignal));
	const sourceAudioRead = audioPath
		? settled(readTrack(audioPath, "audio", readSignal))
		: null;
	const outputAudioRead = audioPath
		? settled(readTrack(outputPath, "audio", readSignal))
		: null;
	const outputTimingRead = settled(
		readRecordingVideoTiming(outputPath, timingOptions),
	);
	let sourceTiming: Awaited<typeof sourceTimingRead>;
	let outputTiming: Awaited<typeof outputTimingRead>;
	let sourceVideo: Awaited<typeof sourceVideoRead>["summary"];
	let outputVideo: Awaited<typeof outputVideoRead>["summary"];
	try {
		sourceTiming = await sourceTimingRead;
		if (sourceTiming.terminalPacketCount !== 1)
			throw new Error("Tied terminal samples require decoded source evidence");
		sourceVideo = (await sourceVideoRead).summary;
		outputVideo = (await outputVideoRead).summary;
		if (JSON.stringify(sourceVideo) !== JSON.stringify(outputVideo))
			throw new RecordingPacketMismatchError(
				`Recording encoded video does not preserve the source (${await explainTrackMismatch(videoPath, outputPath, "video", signal)})`,
			);
		if (audioPath && sourceAudioRead && outputAudioRead) {
			const { tail: sourceTail, ...sourceAudio } = (await sourceAudioRead)
				.summary;
			const { tail: outputTail, ...outputAudio } = (await outputAudioRead)
				.summary;
			if (JSON.stringify(sourceAudio) !== JSON.stringify(outputAudio))
				throw new RecordingPacketMismatchError(
					`Recording encoded audio does not preserve the source (${await explainTrackMismatch(audioPath, outputPath, "audio", signal)})`,
				);
			// MP4 edit-list rounding can change the reported AAC tail without changing decoded samples.
			if (sourceTail?.duration !== outputTail?.duration)
				throw new Error(
					"Recording audio tail requires decoded source evidence",
				);
		}
		outputTiming = await outputTimingRead;
	} finally {
		reads.abort();
	}
	const normalizeTiming = (timing: typeof sourceTiming) => ({
		packets: timing.packetTimelineSha256,
		terminalPackets: timing.terminalPacketCount,
		terminalContent: timing.terminalPacketSha256,
		duration: time(String(timing.lastDurationTicks), `1/${timing.timeScale}`),
	});
	if (
		JSON.stringify(normalizeTiming(sourceTiming)) !==
		JSON.stringify(normalizeTiming(outputTiming))
	)
		throw new RecordingPacketMismatchError(
			"Recording terminal packet timing changed",
		);
	const assertUnchanged = async () => {
		for (const [index, path] of paths.entries()) {
			const after = await lstat(path, { bigint: true });
			const initial = before[index];
			if (
				!after.isFile() ||
				after.dev !== initial.dev ||
				after.ino !== initial.ino ||
				after.size !== initial.size ||
				after.mtimeNs !== initial.mtimeNs ||
				after.ctimeNs !== initial.ctimeNs
			)
				throw new RecordingTimingError(
					"Recording changed during packet verification",
					false,
				);
		}
		signal.throwIfAborted();
	};
	await assertUnchanged();
	return {
		hasAudio: Boolean(audioPath),
		videoPackets: sourceVideo.count,
		videoStartTime: outputVideo.startTime,
		outputTiming,
		assertUnchanged,
	};
}
