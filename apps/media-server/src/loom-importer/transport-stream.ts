import { open, readFile, writeFile } from "node:fs/promises";

const PACKET_BYTES = 188;
const SYNC_BYTE = 0x47;
const HEAD_BYTES = 64 * PACKET_BYTES;

interface TrackList {
	pmtPid: number;
	tracks: Array<{ type: number; pid: number }>;
}

function packetPid(bytes: Uint8Array, packet: number): number {
	return (((bytes[packet + 1] ?? 0) & 0x1f) << 8) | (bytes[packet + 2] ?? 0);
}

// Start and end of the table that begins in this packet, or null when the
// packet does not hold a whole one.
function tableRange(
	bytes: Uint8Array,
	packet: number,
): { start: number; end: number } | null {
	const flags = bytes[packet + 3] ?? 0;
	if (!((bytes[packet + 1] ?? 0) & 0x40) || !(flags & 0x10)) return null;
	const payload =
		packet + 4 + (flags & 0x20 ? 1 + (bytes[packet + 4] ?? 0) : 0);
	const start = payload + 1 + (bytes[payload] ?? 0);
	const end =
		start +
		3 +
		((((bytes[start + 1] ?? 0) & 0x0f) << 8) | (bytes[start + 2] ?? 0));
	return end <= packet + PACKET_BYTES ? { start, end } : null;
}

function* pmtTrackOffsets(
	bytes: Uint8Array,
	{ start, end }: { start: number; end: number },
): Generator<number> {
	let offset =
		start +
		12 +
		((((bytes[start + 10] ?? 0) & 0x0f) << 8) | (bytes[start + 11] ?? 0));
	while (offset + 5 <= end - 4) {
		yield offset;
		offset +=
			5 + ((((bytes[offset + 3] ?? 0) & 0x0f) << 8) | (bytes[offset + 4] ?? 0));
	}
}

export function readTracks(bytes: Uint8Array): TrackList | null {
	let pmtPid: number | null = null;
	for (
		let packet = 0;
		packet + PACKET_BYTES <= bytes.length;
		packet += PACKET_BYTES
	) {
		if (bytes[packet] !== SYNC_BYTE) return null;
		const pid = packetPid(bytes, packet);
		if (pid !== 0 && pid !== pmtPid) continue;
		const table = tableRange(bytes, packet);
		if (!table) continue;
		if (pid === 0) {
			pmtPid = packetPid(bytes, table.start + 9);
			continue;
		}
		const tracks = [...pmtTrackOffsets(bytes, table)].map((offset) => ({
			type: bytes[offset] ?? 0,
			pid: packetPid(bytes, offset),
		}));
		return { pmtPid: pid, tracks };
	}
	return null;
}

function crc32(bytes: Uint8Array): number {
	let crc = 0xffffffff;
	for (const byte of bytes) {
		crc ^= byte << 24;
		for (let bit = 0; bit < 8; bit++)
			crc = crc & 0x80000000 ? (crc << 1) ^ 0x04c11db7 : crc << 1;
	}
	return crc >>> 0;
}

function renameTracks(
	bytes: Uint8Array,
	pmtPid: number,
	renamed: Map<number, number>,
): boolean {
	if (bytes.length % PACKET_BYTES !== 0) return false;
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	const rename = (offset: number) => {
		const pid = renamed.get(packetPid(bytes, offset));
		if (pid === undefined) return;
		bytes[offset + 1] = ((bytes[offset + 1] ?? 0) & 0xe0) | (pid >> 8);
		bytes[offset + 2] = pid & 0xff;
	};
	for (let packet = 0; packet < bytes.length; packet += PACKET_BYTES) {
		if (bytes[packet] !== SYNC_BYTE) return false;
		if (packetPid(bytes, packet) !== pmtPid) {
			rename(packet);
			continue;
		}
		const table = tableRange(bytes, packet);
		if (!table) return false;
		// The clock reference sits where a track entry keeps its id.
		rename(table.start + 7);
		for (const offset of pmtTrackOffsets(bytes, table)) rename(offset);
		view.setUint32(
			table.end - 4,
			crc32(bytes.subarray(table.start, table.end - 4)),
		);
	}
	return true;
}

async function readHead(path: string): Promise<Uint8Array> {
	const handle = await open(path, "r");
	try {
		const { buffer, bytesRead } = await handle.read(
			Buffer.alloc(HEAD_BYTES),
			0,
			HEAD_BYTES,
			0,
		);
		return buffer.subarray(0, bytesRead);
	} finally {
		await handle.close();
	}
}

// Loom sometimes gives a track another id partway through a recording. ffmpeg
// treats that as a new track and the copy drops everything after it, so such a
// segment gets the ids of the first one. Other segments are never written.
export async function keepTrackIds(paths: string[]): Promise<number> {
	let first: TrackList | null = null;
	let changed = 0;
	for (const path of paths) {
		const current = readTracks(await readHead(path));
		if (!current) {
			if (!first) return 0;
			continue;
		}
		if (!first) {
			first = current;
			continue;
		}
		const wanted = first.tracks;
		if (
			current.tracks.length !== wanted.length ||
			current.tracks.some((track, index) => track.type !== wanted[index]?.type)
		)
			continue;
		const renamed = new Map<number, number>();
		for (const [index, track] of current.tracks.entries()) {
			const pid = wanted[index]?.pid;
			if (pid !== undefined && pid !== track.pid) renamed.set(track.pid, pid);
		}
		if (
			renamed.size === 0 ||
			[...renamed.values()].some((pid) => pid === 0 || pid === current.pmtPid)
		)
			continue;
		const bytes = await readFile(path);
		if (!renameTracks(bytes, current.pmtPid, renamed)) continue;
		await writeFile(path, bytes);
		changed++;
	}
	return changed;
}
