import { open, readFile, writeFile } from "node:fs/promises";
import {
	after,
	type ClipSegment,
	readStamp,
	readStamps,
	shiftSegment,
	TICKS,
	wrap,
} from "./join-clips";
import { packets } from "./transport-stream";

// Neighbouring segments share up to a few packets, so a little more than the
// playlist lists is normal.
export const LENGTH_TOLERANCE_SECONDS = 0.5;

const TOLERANCE_TICKS = LENGTH_TOLERANCE_SECONDS * TICKS;
const PACKET_BYTES = 188;
const HEAD_BYTES = 512 * PACKET_BYTES;
const TAIL_BYTES = 4096 * PACKET_BYTES;

const pidOf = (bytes: Uint8Array, packet: number) =>
	(((bytes[packet + 1] ?? 0) & 0x1f) << 8) | (bytes[packet + 2] ?? 0);

// The first and last packets of a segment, which is all it takes to see how
// long it is.
async function readEnds(path: string): Promise<Uint8Array> {
	const handle = await open(path, "r");
	try {
		const { size } = await handle.stat();
		if (size <= HEAD_BYTES + TAIL_BYTES) return await handle.readFile();
		const ends = Buffer.alloc(HEAD_BYTES + TAIL_BYTES);
		await handle.read(ends, 0, HEAD_BYTES, 0);
		const packetsInFile = Math.floor(size / PACKET_BYTES);
		await handle.read(
			ends,
			HEAD_BYTES,
			TAIL_BYTES,
			packetsInFile * PACKET_BYTES - TAIL_BYTES,
		);
		return ends;
	} finally {
		await handle.close();
	}
}

interface Span {
	first: number;
	last: number;
}

function readSpan(bytes: Uint8Array): Span | null {
	const stamps = readStamps(bytes);
	if (!stamps) return null;
	let span: Span | null = null;
	for (const { pts } of stamps) {
		if (pts === null) continue;
		const shown = readStamp(bytes, pts);
		if (!span) span = { first: shown, last: shown };
		if (after(shown, span.first) < 0) span.first = shown;
		if (after(shown, span.last) > 0) span.last = shown;
	}
	return span;
}

// Leaves out every packet of a track from the first one that starts at or
// after the end.
function endAt(bytes: Uint8Array, end: number): Uint8Array | null {
	const stamps = readStamps(bytes);
	if (!stamps) return null;
	const starts = new Map<number, number>();
	for (const { pts, dts } of stamps) {
		if (pts === null) continue;
		starts.set(
			pts - (pts % PACKET_BYTES),
			readStamp(bytes, dts === null ? pts : dts),
		);
	}
	const ended = new Set<number>();
	const kept: Uint8Array[] = [];
	for (const packet of packets(bytes)) {
		const pid = pidOf(bytes, packet);
		const start = starts.get(packet);
		if (start !== undefined && after(start, end) >= 0) ended.add(pid);
		if (!ended.has(pid))
			kept.push(bytes.subarray(packet, packet + PACKET_BYTES));
	}
	return Buffer.concat(kept);
}

// Keeps every segment to the length the playlist gives it. A segment that is
// longer ends there, and the ones after it move up when they started where it
// ended. Segments that are not longer are never written.
export async function keepListedLength(
	segments: ClipSegment[],
	signal: AbortSignal,
): Promise<{ shortened: number; checked: boolean }> {
	let shortened = 0;
	let checked = true;
	let clip = 0;
	let moved = 0;
	let next: number | null = null;
	for (const { path, seconds, clip: current, missing } of segments) {
		signal.throwIfAborted();
		if (current !== clip) {
			clip = current;
			moved = 0;
			next = null;
		}
		const listed = Math.round(seconds * TICKS);
		const span =
			missing || !(listed > 0) ? null : readSpan(await readEnds(path));
		if (!span) {
			if (!missing) checked = false;
			if (next !== null && listed > 0) next = wrap(next + listed);
			continue;
		}
		if (next !== null) {
			const late = after(span.first, next);
			if (late > TOLERANCE_TICKS) moved += late;
			next = null;
		}
		if (after(span.last, span.first) - listed > TOLERANCE_TICKS) {
			const end = wrap(span.first + listed);
			const kept = endAt(await readFile(path), end);
			if (!kept)
				throw new Error("A Loom segment is longer than its playlist says");
			await writeFile(path, kept);
			next = end;
			shortened++;
		}
		if (moved !== 0) await shiftSegment(path, -moved);
	}
	return { shortened, checked };
}
