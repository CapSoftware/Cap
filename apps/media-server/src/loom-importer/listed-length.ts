import { open, rename } from "node:fs/promises";
import {
	after,
	type ClipSegment,
	readStamp,
	readStamps,
	shiftSegment,
	TICKS,
	wrap,
} from "./join-clips";
import { runCommand } from "./media";
import { packets, readSegment } from "./transport-stream";

// Neighbouring segments share up to a few packets, so a little more than the
// playlist lists is normal.
export const LENGTH_TOLERANCE_SECONDS = 0.5;

const TOLERANCE_TICKS = LENGTH_TOLERANCE_SECONDS * TICKS;
const SHORTEN_TIMEOUT_MS = 10 * 60_000;
const MAX_SEGMENT_BYTES = 256 * 1024 * 1024;
const PACKET_BYTES = 188;
const HEAD_BYTES = 512 * PACKET_BYTES;
const TAIL_BYTES = 4096 * PACKET_BYTES;
const AAC_STREAM = 0x0f;
const AAC_FRAME_SAMPLES = 1024;
const AAC_RATES = [
	96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000,
	12_000, 11_025, 8_000, 7_350,
];

const at = (bytes: Uint8Array, offset: number) => bytes[offset] ?? 0;

interface Span {
	first: number;
	// Where the last packet starts, and where the last sound in it does.
	last: number;
}

// The payload of a track from one of its packets on.
function payloadFrom(bytes: Uint8Array, start: number, pid: number) {
	const parts: Uint8Array[] = [];
	for (const packet of packets(bytes)) {
		const current =
			((at(bytes, packet + 1) & 0x1f) << 8) | at(bytes, packet + 2);
		const flags = at(bytes, packet + 3);
		if (packet < start || current !== pid || !(flags & 0x10)) continue;
		const skipped = flags & 0x20 ? 1 + at(bytes, packet + 4) : 0;
		parts.push(bytes.subarray(packet + 4 + skipped, packet + PACKET_BYTES));
	}
	return Buffer.concat(parts);
}

// How far the last AAC frame in a packet starts after the first one.
function aacTicks(payload: Uint8Array): number {
	let offset = 9 + at(payload, 8);
	let frames = 0;
	let rate = 0;
	while (offset + 7 <= payload.length) {
		if (
			at(payload, offset) !== 0xff ||
			(at(payload, offset + 1) & 0xf0) !== 0xf0
		)
			break;
		const bytes =
			((at(payload, offset + 3) & 0x03) << 11) |
			(at(payload, offset + 4) << 3) |
			(at(payload, offset + 5) >> 5);
		if (bytes < 7) break;
		rate ||= AAC_RATES[(at(payload, offset + 2) >> 2) & 0x0f] ?? 0;
		frames++;
		offset += bytes;
	}
	return rate && frames
		? Math.round(((frames - 1) * AAC_FRAME_SAMPLES * TICKS) / rate)
		: 0;
}

// Reads where a segment with a single track starts and ends. Null when it has
// more tracks or is not a plain transport stream.
async function readSpan(path: string): Promise<Span | null> {
	const handle = await open(path, "r");
	try {
		const { size } = await handle.stat();
		const read = async (whole: boolean): Promise<Span | null> => {
			let bytes: Uint8Array;
			if (whole) bytes = await handle.readFile();
			else {
				bytes = Buffer.alloc(HEAD_BYTES + TAIL_BYTES);
				await handle.read(bytes, 0, HEAD_BYTES, 0);
				await handle.read(
					bytes,
					HEAD_BYTES,
					TAIL_BYTES,
					Math.floor(size / PACKET_BYTES) * PACKET_BYTES - TAIL_BYTES,
				);
			}
			const segment = readSegment(bytes);
			const stamps = segment?.tracks.size === 1 ? readStamps(bytes) : null;
			const [track] = segment?.tracks ?? [];
			if (!stamps || !track) return null;
			let span: Span | null = null;
			let lastPacket = 0;
			for (const { pts } of stamps) {
				if (pts === null) continue;
				const shown = readStamp(bytes, pts);
				lastPacket = pts - (pts % PACKET_BYTES);
				span ??= { first: shown, last: shown };
				if (after(shown, span.first) < 0) span.first = shown;
				if (after(shown, span.last) > 0) span.last = shown;
			}
			// No packet starts in the part that was read last, so the end is not known.
			if (!whole && lastPacket < HEAD_BYTES)
				return size <= MAX_SEGMENT_BYTES ? read(true) : null;
			if (span && track[0] === AAC_STREAM)
				span.last = wrap(
					span.last + aacTicks(payloadFrom(bytes, lastPacket, track[1])),
				);
			return span;
		};
		return await read(size <= HEAD_BYTES + TAIL_BYTES);
	} finally {
		await handle.close();
	}
}

async function shorten(path: string, seconds: number, signal: AbortSignal) {
	const shorter = `${path}.short`;
	await runCommand(
		[
			"ffmpeg",
			"-hide_banner",
			"-nostdin",
			"-loglevel",
			"error",
			"-copyts",
			"-f",
			"mpegts",
			"-t",
			seconds.toFixed(6),
			"-i",
			path,
			"-map",
			"0",
			"-c",
			"copy",
			"-muxdelay",
			"0",
			"-muxpreload",
			"0",
			"-mpegts_copyts",
			"1",
			"-f",
			"mpegts",
			"-y",
			shorter,
		],
		SHORTEN_TIMEOUT_MS,
		signal,
	);
	await rename(shorter, path);
}

// Keeps every segment to the length the playlist gives it. A segment that is
// longer ends there, and the ones after it move up when they started where it
// ended. Segments that are not longer are never written. Says how many were
// shortened, whether every one could be compared, and how much they hold.
export async function keepListedLength(
	segments: ClipSegment[],
	signal: AbortSignal,
): Promise<{ shortened: number; checked: boolean; seconds: number }> {
	let shortened = 0;
	let checked = true;
	let held = 0;
	let clip = 0;
	let moved = 0;
	// Where the segment before was listed to end and where it really did.
	let before: { listed: number; real: number } | null = null;
	for (const { path, seconds, clip: current, missing } of segments) {
		signal.throwIfAborted();
		if (current !== clip) {
			clip = current;
			moved = 0;
			before = null;
		}
		// Where the one after a missing segment belongs cannot be told.
		if (missing && before)
			throw new Error("A Loom segment could not be kept to its length");
		const listed = Math.round(seconds * TICKS);
		const span = missing || !(listed > 0) ? null : await readSpan(path);
		if (!span) {
			if (!missing) checked = false;
			before = null;
			continue;
		}
		if (
			before &&
			Math.abs(after(span.first, before.real)) <= TOLERANCE_TICKS &&
			after(span.first, before.listed) > TOLERANCE_TICKS
		)
			moved += after(span.first, before.listed);
		before = null;
		if (after(span.last, span.first) - listed > TOLERANCE_TICKS) {
			await shorten(path, seconds, signal);
			const now = await readSpan(path);
			if (
				!now ||
				Math.abs(after(now.first, span.first)) > TOLERANCE_TICKS ||
				after(now.last, span.first) - listed > TOLERANCE_TICKS
			)
				throw new Error("A Loom segment could not be kept to its length");
			before = { listed: wrap(span.first + listed), real: span.last };
			shortened++;
			span.last = now.last;
		}
		held += Math.max(listed, after(span.last, span.first));
		if (moved !== 0) await shiftSegment(path, -moved);
	}
	return { shortened, checked, seconds: held / TICKS };
}
