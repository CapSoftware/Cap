import type { InputTrack } from "mediabunny";
import { children, readBoxHeader } from "./fragmented-mp4-duration";

const unreadable = () =>
	new Error("Your browser couldn't read the visible part of this MP4.");

type Box = ReturnType<typeof children>[number];

function fields(bytes: Uint8Array, box: Box | undefined) {
	if (!box) throw unreadable();
	const view = new DataView(
		bytes.buffer,
		bytes.byteOffset + box.contentStart,
		box.end - box.contentStart,
	);
	const version = view.getUint8(0);
	if (version > 1) throw unreadable();
	return { view, wide: version === 1 };
}

function trackEnd(bytes: Uint8Array, list: Box, timescale: number) {
	const { view, wide } = fields(bytes, list);
	const count = view.getUint32(4);
	const width = wide ? 8 : 4;
	let duration = 0;
	for (let i = 0; i < count; i++) {
		const offset = 8 + i * (2 * width + 4);
		const length = wide
			? Number(view.getBigUint64(offset))
			: view.getUint32(offset);
		const start = wide
			? Number(view.getBigInt64(offset + width))
			: view.getInt32(offset + width);
		if (view.getUint32(offset + 2 * width) !== 65536 || start < -1)
			throw unreadable();
		duration += length;
		if (!Number.isSafeInteger(duration)) throw unreadable();
		if (start === -1) continue;
		if (i !== count - 1) throw unreadable();
		return length === 0 ? Infinity : duration / timescale;
	}
	throw unreadable();
}

function readTrackEnds(bytes: Uint8Array, contentStart: number) {
	const movie = children(bytes, { contentStart, end: bytes.length });
	const ends = new Map<number, number>();
	for (const track of movie.filter((box) => box.type === "trak")) {
		const parts = children(bytes, track);
		const media = parts.find((box) => box.type === "mdia");
		if (!media) throw unreadable();
		const handler = children(bytes, media).find((box) => box.type === "hdlr");
		if (!handler || handler.contentStart + 12 > handler.end) throw unreadable();
		const kind = String.fromCharCode(
			...bytes.subarray(handler.contentStart + 8, handler.contentStart + 12),
		);
		if (kind !== "vide" && kind !== "soun") continue;
		const edits = parts.filter((box) => box.type === "edts");
		if (!edits.length) continue;
		const lists = edits
			.flatMap((box) => children(bytes, box))
			.filter((box) => box.type === "elst");
		if (lists.length !== 1 || !lists[0]) throw unreadable();
		const movieHeader = fields(
			bytes,
			movie.find((box) => box.type === "mvhd"),
		);
		const timescale = movieHeader.view.getUint32(movieHeader.wide ? 20 : 12);
		const header = fields(
			bytes,
			parts.find((box) => box.type === "tkhd"),
		);
		const id = header.view.getUint32(header.wide ? 20 : 12);
		if (!timescale || !id || ends.has(id)) throw unreadable();
		ends.set(id, trackEnd(bytes, lists[0], timescale));
	}
	return ends;
}

export async function readMp4Presentation(file: Blob, signal?: AbortSignal) {
	let remaining = 1024;
	for (let offset = 0; offset < file.size; ) {
		signal?.throwIfAborted();
		if (--remaining < 0) throw unreadable();
		const header = readBoxHeader(
			new Uint8Array(await file.slice(offset, offset + 16).arrayBuffer()),
			0,
		);
		const size = header.size || file.size - offset;
		if (size < header.header || size > file.size - offset) throw unreadable();
		if (header.type === "moov") {
			if (size > 64 * 1024 * 1024) throw unreadable();
			const bytes = new Uint8Array(
				await file.slice(offset, offset + size).arrayBuffer(),
			);
			return readTrackEnds(bytes, header.header);
		}
		offset += size;
	}
	throw unreadable();
}

type Track = Pick<
	InputTrack,
	"id" | "type" | "getFirstTimestamp" | "computeDuration"
>;

export async function getMp4Trim(
	file: Blob,
	input: {
		getFormat: () => Promise<{ mimeType: string }>;
		getTracks: () => Promise<Track[]>;
	},
	signal?: AbortSignal,
) {
	const { mimeType } = await input.getFormat();
	if (mimeType !== "video/mp4" && mimeType !== "video/quicktime") return;
	const ends = await readMp4Presentation(file, signal);
	if (ends.size === 0) return;
	const tracks = await input.getTracks();
	let edited = false;
	let end = 0;
	let cutEnd = Infinity;
	for (const track of tracks) {
		if (track.type !== "video" && track.type !== "audio") continue;
		signal?.throwIfAborted();
		const first = await track.getFirstTimestamp();
		const last = await track.computeDuration();
		if (!Number.isFinite(first) || !Number.isFinite(last)) throw unreadable();
		const visible = ends.get(track.id) ?? Infinity;
		end = Math.max(end, Math.min(visible, last));
		if (last > visible + 0.1) cutEnd = Math.min(cutEnd, visible);
		if (first < -0.1) edited = true;
	}
	if (!edited && cutEnd === Infinity) return;
	if (end <= 0 || !Number.isFinite(end) || cutEnd < end - 0.1)
		throw unreadable();
	return { start: 0, end };
}
