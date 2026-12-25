import { readFile, stat, writeFile } from "node:fs/promises";
import { isSameProgram, packets, readSegment } from "./transport-stream";

const TICKS = 90_000;
const CLOCK = 2 ** 33;
const RESTART_TICKS = TICKS / 10;
const OVERLAP_TICKS = TICKS / 20;
const FRAME_TICKS = TICKS / 30;
const LONGEST_FRAME_TICKS = TICKS / 10;
const LONGEST_SOUND_PACKET_TICKS = TICKS / 2;
const LONGEST_EXTRA_SOUND_TICKS = TICKS;
const MAX_SEGMENT_BYTES = 256 * 1024 * 1024;

export interface ClipSegment {
	path: string;
	seconds: number;
	clip: number;
	missing: boolean;
}

interface Clip {
	start: number;
	firstDts: number;
	lastPts: number;
	// Where the last packet ends, as far as can be told.
	end: number;
	// The same, for a picture that can stand still.
	held: number;
	// Where the playlist says the clip ends.
	listed: number;
}

const wrap = (ticks: number) => ((ticks % CLOCK) + CLOCK) % CLOCK;
// How far a lies after b on a clock that starts again after 26.5 hours.
const after = (a: number, b: number) => {
	const ticks = wrap(a - b);
	return ticks > CLOCK / 2 ? ticks - CLOCK : ticks;
};

const at = (bytes: Uint8Array, offset: number) => bytes[offset] ?? 0;

const readStamp = (bytes: Uint8Array, offset: number) =>
	((at(bytes, offset) >> 1) & 0x07) * 2 ** 30 +
	((at(bytes, offset + 1) << 22) |
		((at(bytes, offset + 2) >> 1) << 15) |
		(at(bytes, offset + 3) << 7) |
		(at(bytes, offset + 4) >> 1));

function writeStamp(bytes: Uint8Array, offset: number, ticks: number) {
	const high = Math.floor(ticks / 2 ** 30);
	const low = ticks % 2 ** 30;
	bytes[offset] = (at(bytes, offset) & 0xf1) | (high << 1);
	bytes[offset + 1] = low >> 22;
	bytes[offset + 2] = ((low >> 14) & 0xfe) | 1;
	bytes[offset + 3] = low >> 7;
	bytes[offset + 4] = ((low << 1) & 0xfe) | 1;
}

interface Stamps {
	clock: number | null;
	pts: number | null;
	dts: number | null;
}

// Where the times of every packet sit. Null when one cannot be read whole.
function readStamps(bytes: Uint8Array): Stamps[] | null {
	const segment = readSegment(bytes);
	if (!segment) return null;
	const tracks = new Set(segment.tracks.values());
	const found: Stamps[] = [];
	for (const packet of packets(bytes)) {
		if (bytes[packet] !== 0x47) return null;
		const pid = ((at(bytes, packet + 1) & 0x1f) << 8) | at(bytes, packet + 2);
		if (
			(pid === 0 || pid === segment.pmtPid) &&
			!isSameProgram(bytes, packet, segment)
		)
			return null;
		const flags = at(bytes, packet + 3);
		const adaptation = flags & 0x20 ? 1 + at(bytes, packet + 4) : 0;
		const stamps: Stamps = { clock: null, pts: null, dts: null };
		if (adaptation > 1 && at(bytes, packet + 5) & 0x10) {
			if (adaptation < 8) return null;
			stamps.clock = packet + 6;
		}
		if (tracks.has(pid) && at(bytes, packet + 1) & 0x40 && flags & 0x10) {
			const payload = packet + 4 + adaptation;
			const end = packet + 188;
			if (flags & 0xc0 || payload + 9 > end) return null;
			if (
				at(bytes, payload) !== 0 ||
				at(bytes, payload + 1) !== 0 ||
				at(bytes, payload + 2) !== 1
			)
				return null;
			const present = at(bytes, payload + 7) >> 6;
			if (present & 2) stamps.pts = payload + 9;
			if (present === 3) stamps.dts = payload + 14;
			if (payload + (present === 3 ? 19 : present & 2 ? 14 : 9) > end)
				return null;
		}
		if (stamps.clock !== null || stamps.pts !== null) found.push(stamps);
	}
	return found;
}

async function readSpan(
	path: string,
	listedTicks: number,
	isPicture: boolean,
): Promise<Clip | null> {
	if ((await stat(path)).size > MAX_SEGMENT_BYTES) return null;
	const bytes = await readFile(path);
	const stamps = readStamps(bytes);
	if (!stamps) return null;
	let span: Clip | null = null;
	let lastDts = 0;
	let step = 0;
	for (const { pts, dts } of stamps) {
		if (pts === null) continue;
		const shown = readStamp(bytes, pts);
		const decoded = dts === null ? shown : readStamp(bytes, dts);
		if (!span) {
			span = {
				start: shown,
				firstDts: decoded,
				lastPts: shown,
				end: 0,
				held: 0,
				listed: 0,
			};
			lastDts = decoded;
			continue;
		}
		if (after(shown, span.start) < 0) span.start = shown;
		if (after(shown, span.lastPts) > 0) span.lastPts = shown;
		const passed = after(decoded, lastDts);
		if (passed > 0) {
			step = passed;
			lastDts = decoded;
		}
	}
	if (!span) return null;
	// The last packet lasts as long as the step before it, unless the playlist
	// ends sooner. A picture can stand still for seconds, so for finding a
	// restart its last frame counts as a short one.
	const listed = wrap(span.start + listedTicks);
	const rest = after(listed, lastDts);
	const longest = isPicture ? LONGEST_FRAME_TICKS : LONGEST_SOUND_PACKET_TICKS;
	const held = Math.min(
		step || (isPicture ? FRAME_TICKS : listedTicks),
		rest > 0 ? Math.max(rest, FRAME_TICKS) : longest,
	);
	const end = isPicture ? Math.min(held, LONGEST_FRAME_TICKS) : held;
	const shown = wrap(span.lastPts + Math.min(end, FRAME_TICKS));
	const decoded = wrap(lastDts + end);
	return {
		...span,
		end: after(shown, decoded) > 0 ? shown : decoded,
		held: wrap(lastDts + held),
		listed,
	};
}

async function shiftSegment(path: string, ticks: number) {
	const bytes = await readFile(path);
	const stamps = readStamps(bytes);
	if (!stamps) throw new Error("A Loom segment changed while it was joined");
	for (const { clock, pts, dts } of stamps) {
		if (clock !== null) {
			const last = at(bytes, clock + 4);
			const base = wrap(
				at(bytes, clock) * 2 ** 25 +
					((at(bytes, clock + 1) << 17) |
						(at(bytes, clock + 2) << 9) |
						(at(bytes, clock + 3) << 1) |
						(last >> 7)) +
					ticks,
			);
			const low = base % 2 ** 25;
			bytes[clock] = Math.floor(base / 2 ** 25);
			bytes[clock + 1] = low >> 17;
			bytes[clock + 2] = low >> 9;
			bytes[clock + 3] = low >> 1;
			bytes[clock + 4] = ((low & 1) << 7) | (last & 0x7f);
		}
		for (const offset of [pts, dts])
			if (offset !== null)
				writeStamp(bytes, offset, wrap(readStamp(bytes, offset) + ticks));
	}
	await writeFile(path, bytes);
}

async function readClips(
	segments: ClipSegment[],
	isPicture: boolean,
	signal: AbortSignal,
): Promise<Clip[] | null> {
	const clips: Clip[] = [];
	const count = (segments.at(-1)?.clip ?? 0) + 1;
	for (let index = 0; index < count; index++) {
		let clip: Clip | null = null;
		let missing = 0;
		for (const segment of segments) {
			if (segment.clip !== index) continue;
			signal.throwIfAborted();
			if (!Number.isFinite(segment.seconds)) return null;
			const ticks = Math.round(segment.seconds * TICKS);
			if (segment.missing) {
				if (clip) {
					clip.listed = wrap(clip.listed + ticks);
					clip.end = wrap(clip.end + ticks);
					clip.held = wrap(clip.held + ticks);
				} else missing += ticks;
				continue;
			}
			const span = await readSpan(segment.path, ticks, isPicture);
			if (!span) return null;
			clip = clip
				? { ...span, start: clip.start, firstDts: clip.firstDts }
				: {
						...span,
						start: wrap(span.start - missing),
						firstDts: wrap(span.firstDts - missing),
					};
		}
		if (!clip) return null;
		clips.push(clip);
	}
	return clips;
}

// How long a clip lasts: as long as the playlist says, but not longer than its
// sound and its picture, and not shorter than its last picture.
function clipTicks(clips: Clip[], picture: Clip): number {
	const ends = clips.map((clip) => after(clip.held, picture.start));
	const frame = after(picture.end, picture.lastPts);
	return Math.max(
		after(picture.lastPts, picture.start) + (frame > 0 ? frame : FRAME_TICKS),
		Math.min(after(picture.listed, picture.start), Math.max(...ends)),
	);
}

// Loom joins clips, such as an intro and a recording, by starting the clock
// again at the join. ffmpeg corrects the sound and the picture one after the
// other, which counts a clip twice and leaves a freeze. Every later clip is
// moved to where the one before it ends, sound and picture by the same amount.
// The first playlist is the picture. Nothing is written unless every clip has
// all its tracks, every segment can be read, no sound runs far past its
// picture, and sound and picture restart at the same joins.
export async function joinClips(
	playlists: ClipSegment[][],
	signal: AbortSignal,
): Promise<boolean> {
	const count = (playlists[0]?.at(-1)?.clip ?? 0) + 1;
	if (
		count < 2 ||
		playlists.some((segments) => (segments.at(-1)?.clip ?? 0) + 1 !== count)
	)
		return false;
	const tracks: Clip[][] = [];
	for (const [index, segments] of playlists.entries()) {
		const clips = await readClips(segments, index === 0, signal);
		if (!clips) return false;
		tracks.push(clips);
	}
	const shifts: number[] = [];
	let last: Clip[] = [];
	for (let index = 0; index < count; index++) {
		const clips = tracks.flatMap((track) => track[index] ?? []);
		const picture = clips[0];
		if (!picture) return false;
		if (
			index < count - 1 &&
			clips.some(
				(clip) =>
					after(clip.end, picture.end) > LONGEST_EXTRA_SOUND_TICKS &&
					after(clip.end, picture.listed) > LONGEST_EXTRA_SOUND_TICKS,
			)
		)
			return false;
		const before = last[0];
		const joins = last.map((clip, track) =>
			after(clips[track]?.firstDts ?? clip.end, clip.end),
		);
		const starts = last.map((clip, track) =>
			after(clips[track]?.start ?? clip.end, clip.end),
		);
		let shift = shifts.at(-1) ?? 0;
		const restarts = starts.filter((ticks) => ticks < -RESTART_TICKS).length;
		if (restarts !== 0 && restarts !== starts.length) return false;
		if (before && restarts !== 0) {
			const move = after(before.start, picture.start) + clipTicks(last, before);
			// ffmpeg takes a step back of 100 ms for another restart.
			shift +=
				move +
				Math.max(0, ...joins.map((ticks) => -OVERLAP_TICKS - (ticks + move)));
		}
		shifts.push(shift);
		last = clips;
	}
	if (shifts.every((ticks) => ticks === 0)) return false;
	for (const segments of playlists)
		for (const { path, clip, missing } of segments) {
			const ticks = shifts[clip] ?? 0;
			signal.throwIfAborted();
			if (!missing && ticks !== 0) await shiftSegment(path, ticks);
		}
	return true;
}
