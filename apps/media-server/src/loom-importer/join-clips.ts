import { readFile, writeFile } from "node:fs/promises";
import { packets, readSegment } from "./transport-stream";

const TICKS = 90_000;
const CLOCK = 2 ** 33;
const RESTART_TICKS = TICKS / 10;
const OVERLAP_TICKS = TICKS / 20;
const MAX_SEGMENT_BYTES = 256 * 1024 * 1024;

export interface ClipSegment {
	path: string;
	seconds: number;
	clip: number;
	missing: boolean;
}

interface Clip {
	start: number;
	end: number;
	firstDts: number;
	lastDts: number;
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

async function readSpan(path: string) {
	const bytes = await readFile(path);
	const stamps = bytes.length <= MAX_SEGMENT_BYTES ? readStamps(bytes) : null;
	if (!stamps) return null;
	let span: { start: number; firstDts: number; lastDts: number } | null = null;
	for (const { pts, dts } of stamps) {
		if (pts === null) continue;
		const shown = readStamp(bytes, pts);
		const decoded = dts === null ? shown : readStamp(bytes, dts);
		if (!span) {
			span = { start: shown, firstDts: decoded, lastDts: decoded };
			continue;
		}
		if (after(shown, span.start) < 0) span.start = shown;
		if (after(decoded, span.lastDts) > 0) span.lastDts = decoded;
	}
	return span;
}

async function shiftSegment(path: string, ticks: number) {
	const bytes = await readFile(path);
	for (const { clock, pts, dts } of readStamps(bytes) ?? []) {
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

async function readClips(segments: ClipSegment[]): Promise<Clip[] | null> {
	const clips: Clip[] = [];
	const count = (segments.at(-1)?.clip ?? 0) + 1;
	for (let index = 0; index < count; index++) {
		let clip: Clip | null = null;
		let missingTicks = 0;
		for (const segment of segments) {
			if (segment.clip !== index) continue;
			const ticks = Math.round(segment.seconds * TICKS);
			if (segment.missing) {
				if (clip) clip.end = wrap(clip.end + ticks);
				else missingTicks += ticks;
				continue;
			}
			const span = await readSpan(segment.path);
			if (!span) return null;
			const end = wrap(span.start + ticks);
			clip = clip
				? { ...clip, end, lastDts: span.lastDts }
				: { ...span, start: wrap(span.start - missingTicks), end };
		}
		if (!clip) return null;
		clips.push(clip);
	}
	return clips;
}

// Loom joins clips, such as an intro and a recording, by starting the clock
// again at the join. ffmpeg corrects the sound and the picture one after the
// other, which counts a clip twice and leaves a freeze. Every later clip is
// moved to where the one before it ends, sound and picture by the same amount.
// The first playlist is the picture. Nothing is written unless every segment
// can be read and all playlists restart at the same joins.
export async function joinClips(playlists: ClipSegment[][]): Promise<boolean> {
	const counts = playlists.map((segments) => (segments.at(-1)?.clip ?? 0) + 1);
	if ((counts[0] ?? 0) < 2 || counts.some((count) => count !== counts[0]))
		return false;
	const tracks: Clip[][] = [];
	for (const segments of playlists) {
		const clips = await readClips(segments);
		if (!clips) return false;
		tracks.push(clips);
	}
	const picture = tracks[0] ?? [];
	const shifts = [0];
	for (let index = 1; index < picture.length; index++) {
		const previous = shifts[index - 1] ?? 0;
		const joins = tracks.map((clips) => {
			const before = clips[index - 1];
			const clip = clips[index];
			return before && clip ? after(clip.firstDts, before.lastDts) : 0;
		});
		const restarts = joins.filter((ticks) => ticks < -RESTART_TICKS).length;
		if (restarts === 0) {
			shifts.push(previous);
			continue;
		}
		if (restarts !== tracks.length) return false;
		const before = picture[index - 1];
		const clip = picture[index];
		if (!before || !clip) return false;
		const move = after(before.end, clip.start);
		const overlap = Math.max(
			0,
			...joins.map((ticks) => -OVERLAP_TICKS - (ticks + move)),
		);
		shifts.push(previous + move + overlap);
	}
	if (shifts.every((ticks) => ticks === 0)) return false;
	for (const segments of playlists)
		for (const { path, clip, missing } of segments) {
			const ticks = shifts[clip] ?? 0;
			if (!missing && ticks !== 0) await shiftSegment(path, ticks);
		}
	return true;
}
