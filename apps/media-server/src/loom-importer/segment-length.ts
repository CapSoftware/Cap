import { open } from "node:fs/promises";
import { after, readStamp } from "./join-clips";
import {
	logLengthRefusal,
	PartLengths,
	SEGMENT_TOLERANCE_SECONDS,
} from "./length-refusal";
import { readSegment } from "./transport-stream";

const TICKS = 90_000;
const PACKET_BYTES = 188;
const CHUNK_BYTES = 4096 * PACKET_BYTES;
// A sound packet is at most 64 KB. Only a damaged segment goes on for longer.
const MAX_PACKET_PARTS = Math.ceil(65_536 / 160);
const AAC_STREAM = 0x0f;
const AAC_FRAME_SAMPLES = 1024;
const AAC_RATES = [
	96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000,
	12_000, 11_025, 8_000, 7_350,
];

export class LoomLengthMismatchError extends Error {
	constructor() {
		super("This Loom recording's parts do not match its length");
	}
}

const at = (bytes: Uint8Array, offset: number) => bytes[offset] ?? 0;

interface Track {
	first: number;
	last: number;
	lastPacket: { start: number; parts: Uint8Array[] };
}

// One packet can carry several seconds of AAC and only says when the first starts.
function aacTicks(parts: Uint8Array[]) {
	const payload = Buffer.concat(parts);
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
		? {
				ticks: ((frames - 1) * AAC_FRAME_SAMPLES * TICKS) / rate,
				step: (AAC_FRAME_SAMPLES * TICKS) / rate,
			}
		: null;
}

export interface SegmentSpan {
	picture: number | null;
	sound: { first: number; end: number; seconds: number } | null;
	first: number;
	last: number;
	// How much the longest track holds.
	seconds: number;
}

// Null when the file is not a plain transport stream.
export async function readSegmentSpan(
	path: string,
	signal: AbortSignal,
): Promise<SegmentSpan | null> {
	const handle = await open(path, "r");
	try {
		const chunk = Buffer.alloc(CHUNK_BYTES);
		const tracks = new Map<number, Track | null>();
		let aac: number | undefined;
		let video: number | undefined;
		for (let position = 0; ; position += CHUNK_BYTES) {
			signal.throwIfAborted();
			const { bytesRead } = await handle.read(chunk, 0, CHUNK_BYTES, position);
			if (position === 0) {
				const segment = readSegment(chunk.subarray(0, bytesRead));
				if (!segment) return null;
				for (const pid of segment.tracks.values()) tracks.set(pid, null);
				aac = segment.tracks.get(AAC_STREAM);
				video = segment.tracks.get(0x1b) ?? segment.tracks.get(0x24);
			}
			for (
				let packet = 0;
				packet + PACKET_BYTES <= bytesRead;
				packet += PACKET_BYTES
			) {
				if (chunk[packet] !== 0x47) return null;
				const pid =
					((at(chunk, packet + 1) & 0x1f) << 8) | at(chunk, packet + 2);
				const flags = at(chunk, packet + 3);
				const track = tracks.get(pid);
				if (track === undefined || !(flags & 0x10)) continue;
				const end = packet + PACKET_BYTES;
				const payload =
					packet + 4 + (flags & 0x20 ? 1 + at(chunk, packet + 4) : 0);
				if (!(at(chunk, packet + 1) & 0x40)) {
					if (
						pid === aac &&
						track &&
						track.lastPacket.parts.length < MAX_PACKET_PARTS
					)
						track.lastPacket.parts.push(
							Uint8Array.prototype.slice.call(chunk, payload, end),
						);
					continue;
				}
				if (payload + 14 > end || !(at(chunk, payload + 7) & 0x80)) continue;
				const shown = readStamp(chunk, payload + 9);
				const lastPacket = {
					start: shown,
					parts:
						pid === aac
							? [Uint8Array.prototype.slice.call(chunk, payload, end)]
							: [],
				};
				if (!track) tracks.set(pid, { first: shown, last: shown, lastPacket });
				else {
					if (after(shown, track.first) < 0) track.first = shown;
					if (after(shown, track.last) > 0) track.last = shown;
					track.lastPacket = lastPacket;
				}
			}
			if (bytesRead < CHUNK_BYTES) break;
		}
		let span = null as SegmentSpan | null;
		for (const [pid, track] of tracks) {
			if (!track) continue;
			const packet = pid === aac ? aacTicks(track.lastPacket.parts) : null;
			const inLastPacket = track.lastPacket.start + (packet?.ticks ?? 0);
			const last =
				after(inLastPacket, track.last) > 0 ? inLastPacket : track.last;
			const seconds = after(last, track.first) / TICKS;
			span = {
				picture: pid === video ? seconds : (span?.picture ?? null),
				sound: packet
					? { first: track.first, end: last + packet.step, seconds }
					: (span?.sound ?? null),
				first:
					span && after(track.first, span.first) > 0 ? span.first : track.first,
				last: span && after(last, span.last) < 0 ? span.last : last,
				seconds: Math.max(seconds, span?.seconds ?? 0),
			};
		}
		return span;
	} finally {
		await handle.close();
	}
}

export interface ListedSegment {
	path: string;
	seconds: number;
	clip: number;
	missing: boolean;
}

// Compares the segments of one playlist with what it lists. Returns how long
// they run on their own clock, or null when one could not be compared. Segments
// can overlap a little, so adding up what they hold would give too much.
export async function readClockSeconds(
	segments: ListedSegment[],
	signal: AbortSignal,
	lengths = new PartLengths([segments]),
): Promise<number | null> {
	const clips = new Map<
		number,
		{
			first: number;
			last: number;
			held: number;
			longs: number;
			endsLong: boolean;
		}
	>();
	const listed = new Map<number, number>();
	const lost = new Map<number, number>();
	const add = (into: Map<number, number>, clip: number, seconds: number) =>
		into.set(clip, (into.get(clip) ?? 0) + seconds);
	let compared = true;
	for (const [index, { path, seconds, clip, missing }] of segments.entries()) {
		const span =
			!missing && seconds > 0 ? await readSegmentSpan(path, signal) : null;
		if (!span) {
			if (missing) lengths.missingPart();
			else {
				compared = false;
				lengths.unreadablePart(index === segments.length - 1);
			}
			add(lost, clip, seconds);
			continue;
		}
		const known = clips.get(clip);
		const long = span.seconds > seconds + SEGMENT_TOLERANCE_SECONDS;
		const gap = known ? after(span.first, known.last) / TICKS : 0;
		const bridged = gap - (lost.get(clip) ?? 0);
		lengths.part(
			span,
			seconds,
			index >= segments.length - 2,
			bridged,
			segments[index - 1]?.clip === clip,
		);
		// Loom can swap the lengths it lists for the last two segments. So once a
		// segment holds more than it lists, refuse only a segment that goes back
		// over the ones before it, or a clip whose segments hold more than the
		// playlist lists. A segment's span ends where its last frame starts, so
		// a short gap, less what lost segments in it list, counts as held; a longer
		// one is a clock jump. A lost or unreadable segment only lends its
		// listed length when it ends the clip right after its one long segment,
		// the way a swap leaves it.
		if (
			(long || (known?.longs ?? 0) > 0) &&
			known &&
			after(span.first, known.last) < -SEGMENT_TOLERANCE_SECONDS * TICKS
		) {
			logLengthRefusal({ rule: "backwards", lengths, seconds: -gap });
			throw new LoomLengthMismatchError();
		}
		const start = known && gap < 0 ? known.last : span.first;
		add(listed, clip, seconds);
		lost.delete(clip);
		const { first, last } = known ?? span;
		clips.set(clip, {
			first: after(span.first, first) < 0 ? span.first : first,
			last: after(span.last, last) > 0 ? span.last : last,
			held:
				(known?.held ?? 0) +
				Math.max(0, after(span.last, start)) / TICKS +
				(bridged > 0 && bridged <= SEGMENT_TOLERANCE_SECONDS ? bridged : 0),
			longs: (known?.longs ?? 0) + (long ? 1 : 0),
			endsLong: long,
		});
	}
	for (const [clip, { held, longs, endsLong }] of clips) {
		const lent = longs === 1 && endsLong ? (lost.get(clip) ?? 0) : 0;
		if (
			longs > 0 &&
			held > (listed.get(clip) ?? 0) + lent + SEGMENT_TOLERANCE_SECONDS
		) {
			logLengthRefusal({
				rule: "clip",
				lengths,
				seconds: held - (listed.get(clip) ?? 0) - lent,
			});
			throw new LoomLengthMismatchError();
		}
	}
	const clock = compared
		? [...clips.values()].reduce(
				(sum, { first, last }) => sum + after(last, first) / TICKS,
				0,
			)
		: null;
	lengths.finishPlaylist(clock);
	return clock;
}
