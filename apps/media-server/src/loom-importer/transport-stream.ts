import { open, readFile, writeFile } from "node:fs/promises";

const PACKET_BYTES = 188;
const SYNC_BYTE = 0x47;
const HEAD_BYTES = 64 * PACKET_BYTES;
const MAX_SEGMENT_BYTES = 256 * 1024 * 1024;
const PAT_TABLE = 0;
const PMT_TABLE = 2;

interface Segment {
	pmtPid: number;
	// Track id by stream type. Only read when no two tracks share a type.
	tracks: Map<number, number>;
}

const byte = (bytes: Uint8Array, offset: number) => bytes[offset] ?? 0;
const pidAt = (bytes: Uint8Array, offset: number) =>
	((byte(bytes, offset) & 0x1f) << 8) | byte(bytes, offset + 1);
const lengthAt = (bytes: Uint8Array, offset: number) =>
	((byte(bytes, offset) & 0x0f) << 8) | byte(bytes, offset + 1);

function setPid(bytes: Uint8Array, offset: number, pid: number) {
	bytes[offset] = (byte(bytes, offset) & 0xe0) | (pid >> 8);
	bytes[offset + 1] = pid & 0xff;
}

// Start and end of a table that sits whole in this packet.
function tableRange(
	bytes: Uint8Array,
	packet: number,
	tableId: number,
	minimumBytes: number,
): { start: number; end: number } | null {
	const flags = byte(bytes, packet + 3);
	const startsTable = byte(bytes, packet + 1) & 0x40;
	if (!startsTable || flags & 0xc0 || !(flags & 0x10)) return null;
	const payload = packet + 4 + (flags & 0x20 ? 1 + byte(bytes, packet + 4) : 0);
	const start = payload + 1 + byte(bytes, payload);
	const end = start + 3 + lengthAt(bytes, start + 1);
	return byte(bytes, start) === tableId &&
		end - start >= minimumBytes &&
		end <= packet + PACKET_BYTES
		? { start, end }
		: null;
}

function readPmtPid(bytes: Uint8Array, packet: number): number | null {
	const table = tableRange(bytes, packet, PAT_TABLE, 16);
	if (!table) return null;
	const programs: number[] = [];
	for (let entry = table.start + 8; entry + 4 <= table.end - 4; entry += 4)
		if (byte(bytes, entry) || byte(bytes, entry + 1))
			programs.push(pidAt(bytes, entry + 2));
	return programs.length === 1 ? (programs[0] ?? null) : null;
}

function readPmt(bytes: Uint8Array, packet: number) {
	const table = tableRange(bytes, packet, PMT_TABLE, 21);
	if (!table) return null;
	const entries: number[] = [];
	const tracks = new Map<number, number>();
	let entry = table.start + 12 + lengthAt(bytes, table.start + 10);
	while (entry + 5 <= table.end - 4) {
		const type = byte(bytes, entry);
		if (tracks.has(type)) return null;
		tracks.set(type, pidAt(bytes, entry + 1));
		entries.push(entry);
		entry += 5 + lengthAt(bytes, entry + 3);
	}
	return entry === table.end - 4 && entries.length > 0
		? { ...table, entries, tracks }
		: null;
}

export function* packets(bytes: Uint8Array): Generator<number> {
	for (
		let packet = 0;
		packet + PACKET_BYTES <= bytes.length;
		packet += PACKET_BYTES
	)
		yield packet;
}

export function readSegment(bytes: Uint8Array): Segment | null {
	let pmtPid: number | null = null;
	for (const packet of packets(bytes)) {
		if (bytes[packet] !== SYNC_BYTE) return null;
		const pid = pidAt(bytes, packet + 1);
		if (pid === 0) {
			pmtPid = readPmtPid(bytes, packet);
			if (pmtPid === null) return null;
		} else if (pid === pmtPid) {
			const pmt = readPmt(bytes, packet);
			return pmt && { pmtPid, tracks: pmt.tracks };
		}
	}
	return null;
}

function crc32(bytes: Uint8Array): number {
	let crc = 0xffffffff;
	for (const value of bytes) {
		crc ^= value << 24;
		for (let bit = 0; bit < 8; bit++)
			crc = crc & 0x80000000 ? (crc << 1) ^ 0x04c11db7 : crc << 1;
	}
	return crc >>> 0;
}

const sameTracks = (a: Map<number, number>, b: Map<number, number>) =>
	a.size === b.size && [...a].every(([type, pid]) => b.get(type) === pid);

// Whether a table in the middle of a segment still says what its first ones did.
export function isSameProgram(
	bytes: Uint8Array,
	packet: number,
	segment: Segment,
): boolean {
	if (pidAt(bytes, packet + 1) === 0)
		return readPmtPid(bytes, packet) === segment.pmtPid;
	const pmt = readPmt(bytes, packet);
	return pmt !== null && sameTracks(pmt.tracks, segment.tracks);
}

// Returns false, with the bytes partly changed, when anything in the segment
// is not what its first packets said. The caller then keeps the file as it is.
function renameTracks(
	bytes: Uint8Array,
	{ pmtPid, tracks }: Segment,
	renamed: Map<number, number>,
): boolean {
	const taken = new Set(renamed.values());
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	const rename = (offset: number) => {
		const pid = renamed.get(pidAt(bytes, offset));
		if (pid !== undefined) setPid(bytes, offset, pid);
	};
	for (const packet of packets(bytes)) {
		if (bytes[packet] !== SYNC_BYTE) return false;
		const pid = pidAt(bytes, packet + 1);
		if (taken.has(pid) && !renamed.has(pid)) return false;
		if (pid === 0) {
			if (readPmtPid(bytes, packet) !== pmtPid) return false;
		} else if (pid === pmtPid) {
			const pmt = readPmt(bytes, packet);
			if (!pmt || !sameTracks(pmt.tracks, tracks)) return false;
			rename(pmt.start + 8);
			for (const entry of pmt.entries) rename(entry + 1);
			view.setUint32(
				pmt.end - 4,
				crc32(bytes.subarray(pmt.start, pmt.end - 4)),
			);
		} else rename(packet + 1);
	}
	return true;
}

async function readHead(path: string): Promise<Uint8Array | null> {
	const handle = await open(path, "r");
	try {
		if ((await handle.stat()).size > MAX_SEGMENT_BYTES) return null;
		const head = Buffer.alloc(HEAD_BYTES);
		const { bytesRead } = await handle.read(head, 0, HEAD_BYTES, 0);
		return head.subarray(0, bytesRead);
	} finally {
		await handle.close();
	}
}

// Loom sometimes gives a track another id partway through a recording. ffmpeg
// treats that as a new track and the copy drops everything after it, so such a
// segment gets the ids of the first one. Every other segment, and any that is
// not a plain single program, is never written.
export async function keepTrackIds(paths: string[]): Promise<number> {
	let first: Segment | null = null;
	let changed = 0;
	for (const path of paths) {
		const head = await readHead(path);
		const current = head && readSegment(head);
		if (!first) {
			if (!current) return 0;
			first = current;
			continue;
		}
		if (!current || current.tracks.size !== first.tracks.size) continue;
		const renamed = new Map<number, number>();
		let comparable = true;
		for (const [type, pid] of current.tracks) {
			const wanted = first.tracks.get(type);
			if (wanted === undefined || wanted === current.pmtPid) comparable = false;
			else if (wanted !== pid) renamed.set(pid, wanted);
		}
		if (!comparable || renamed.size === 0) continue;
		const bytes = await readFile(path);
		if (!renameTracks(bytes, current, renamed)) continue;
		await writeFile(path, bytes);
		changed++;
	}
	return changed;
}
