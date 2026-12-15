// Just enough ISO BMFF to (1) index a source recording from its moov alone,
// so chunk workers can download only the bytes their frames need, and (2)
// write the final export's ftyp+moov once every chunk has reported its
// sample table. The mdat is assembled by the chunk workers themselves as
// multipart parts, so this never touches media data.

type Box = { type: string; start: number; headerSize: number; size: number };

function readBoxes(data: Uint8Array, start: number, end: number): Box[] {
	const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
	const boxes: Box[] = [];
	let offset = start;
	while (offset + 8 <= end) {
		let size = view.getUint32(offset);
		const type = String.fromCharCode(...data.subarray(offset + 4, offset + 8));
		let headerSize = 8;
		if (size === 1) {
			size = Number(view.getBigUint64(offset + 8));
			headerSize = 16;
		} else if (size === 0) {
			size = end - offset;
		}
		if (size < headerSize || offset + size > end) break;
		boxes.push({ type, start: offset, headerSize, size });
		offset += size;
	}
	return boxes;
}

function child(data: Uint8Array, box: Box, type: string, skip = 0) {
	return readBoxes(
		data,
		box.start + box.headerSize + skip,
		box.start + box.size,
	).find((candidate) => candidate.type === type);
}

function children(data: Uint8Array, box: Box, type: string) {
	return readBoxes(
		data,
		box.start + box.headerSize,
		box.start + box.size,
	).filter((candidate) => candidate.type === type);
}

/** Top-level layout from the first bytes: where moov lives. */
export function locateMoov(head: Uint8Array, fileSize: number) {
	const view = new DataView(head.buffer, head.byteOffset, head.byteLength);
	let offset = 0;
	while (offset + 16 <= head.byteLength || offset + 8 <= head.byteLength) {
		let size = view.getUint32(offset);
		const type = String.fromCharCode(...head.subarray(offset + 4, offset + 8));
		if (size === 1) size = Number(view.getBigUint64(offset + 8));
		else if (size === 0) size = fileSize - offset;
		if (type === "moov") return { start: offset, size };
		if (size < 8) break;
		offset += size;
		if (offset >= fileSize) break;
		if (offset + 16 > head.byteLength) {
			// Past the head we fetched: the next box header is at `offset`.
			return { next: offset };
		}
	}
	return null;
}

export type TrackIndex = {
	timescale: number;
	/** Per sample, in decode order. */
	times: Float64Array;
	offsets: Float64Array;
	sizes: Uint32Array;
	keyframes: Uint32Array;
};

// Sources are user uploads: a sample count drives several allocations, so it
// is capped (about 23 h at 60 fps) and every table must fit inside its box.
const MAX_SAMPLES = 5_000_000;

/** Index the first video track of a moov box (bytes = the whole moov). */
export function indexVideoTrack(moov: Uint8Array): TrackIndex {
	const root = readBoxes(moov, 0, moov.byteLength).find(
		(box) => box.type === "moov",
	);
	if (!root) throw new Error("not a moov box");
	const view = new DataView(moov.buffer, moov.byteOffset, moov.byteLength);
	for (const trak of children(moov, root, "trak")) {
		const mdia = child(moov, trak, "mdia");
		if (!mdia) continue;
		const hdlr = child(moov, mdia, "hdlr");
		if (!hdlr) continue;
		const handler = String.fromCharCode(
			...moov.subarray(
				hdlr.start + hdlr.headerSize + 8,
				hdlr.start + hdlr.headerSize + 12,
			),
		);
		if (handler !== "vide") continue;
		const mdhd = child(moov, mdia, "mdhd");
		const minf = child(moov, mdia, "minf");
		const stbl = minf && child(moov, minf, "stbl");
		if (!mdhd || !stbl) continue;
		const version = moov[mdhd.start + mdhd.headerSize] ?? 0;
		const timescale = view.getUint32(
			mdhd.start + mdhd.headerSize + (version === 1 ? 20 : 12),
		);
		// Full-box tables: `countAt` bytes into the body sits the entry count,
		// and `entrySize`-byte entries follow it.
		const table = (type: string, countAt: number, entrySize: number) => {
			const box = child(moov, stbl, type);
			if (!box) return null;
			const body = box.start + box.headerSize;
			const entries = view.getUint32(body + countAt);
			if (
				countAt + 4 + entries * entrySize > box.size - box.headerSize ||
				entries > MAX_SAMPLES
			) {
				throw new Error(`${type} lists more entries than it holds`);
			}
			return { body, entries };
		};

		const stszBox = child(moov, stbl, "stsz");
		if (!stszBox) throw new Error("no stsz");
		const stsz = stszBox.start + stszBox.headerSize;
		const uniform = view.getUint32(stsz + 4);
		const count = view.getUint32(stsz + 8);
		if (count > MAX_SAMPLES) throw new Error(`${count} video samples`);
		if (!uniform) table("stsz", 8, 4);
		const sizes = new Uint32Array(count);
		for (let index = 0; index < count; index++) {
			sizes[index] = uniform || view.getUint32(stsz + 12 + index * 4);
		}

		const times = new Float64Array(count);
		const sttsTable = table("stts", 4, 8);
		if (sttsTable !== null) {
			const { body: stts, entries } = sttsTable;
			let sample = 0;
			let time = 0;
			for (let entry = 0; entry < entries; entry++) {
				const sampleCount = view.getUint32(stts + 8 + entry * 8);
				const delta = view.getUint32(stts + 12 + entry * 8);
				for (let index = 0; index < sampleCount && sample < count; index++) {
					times[sample++] = time / timescale;
					time += delta;
				}
			}
		}

		const chunkOffsets: number[] = [];
		const stco = table("stco", 4, 4);
		const co64 = stco ? null : table("co64", 4, 8);
		if (stco !== null) {
			for (let index = 0; index < stco.entries; index++) {
				chunkOffsets.push(view.getUint32(stco.body + 8 + index * 4));
			}
		} else if (co64 !== null) {
			for (let index = 0; index < co64.entries; index++) {
				chunkOffsets.push(Number(view.getBigUint64(co64.body + 8 + index * 8)));
			}
		}
		const stscTable = table("stsc", 4, 12);
		if (stscTable === null) throw new Error("no stsc");
		const { body: stsc, entries: stscEntries } = stscTable;
		const offsets = new Float64Array(count);
		let sample = 0;
		for (let entry = 0; entry < stscEntries; entry++) {
			const firstChunk = view.getUint32(stsc + 8 + entry * 12) - 1;
			const perChunk = view.getUint32(stsc + 12 + entry * 12);
			const lastChunk = Math.min(
				chunkOffsets.length,
				entry + 1 < stscEntries
					? view.getUint32(stsc + 8 + (entry + 1) * 12) - 1
					: chunkOffsets.length,
			);
			for (
				let chunk = firstChunk;
				chunk < lastChunk && sample < count;
				chunk++
			) {
				let offset = chunkOffsets[chunk] ?? 0;
				for (let index = 0; index < perChunk && sample < count; index++) {
					offsets[sample] = offset;
					offset += sizes[sample] ?? 0;
					sample++;
				}
			}
		}

		const stssTable = table("stss", 4, 4);
		let keyframes: Uint32Array;
		if (stssTable === null) {
			keyframes = Uint32Array.from({ length: count }, (_, index) => index);
		} else {
			const { body: stss, entries } = stssTable;
			keyframes = new Uint32Array(entries);
			for (let index = 0; index < entries; index++) {
				keyframes[index] = view.getUint32(stss + 8 + index * 4) - 1;
			}
		}
		return { timescale, times, offsets, sizes, keyframes };
	}
	throw new Error("no video track");
}

const KEYFRAME_GAP_BOUNDARY_EPSILON = 1e-5;

function readBoxesStrict(
	data: Uint8Array,
	start: number,
	end: number,
): Box[] | null {
	const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
	const boxes: Box[] = [];
	let offset = start;
	while (offset < end) {
		if (offset + 8 > end) return null;
		let size = view.getUint32(offset);
		const type = String.fromCharCode(...data.subarray(offset + 4, offset + 8));
		let headerSize = 8;
		if (size === 1) {
			if (offset + 16 > end) return null;
			const bigSize = view.getBigUint64(offset + 8);
			if (bigSize < 16n || bigSize > BigInt(Number.MAX_SAFE_INTEGER)) {
				return null;
			}
			size = Number(bigSize);
			headerSize = 16;
		} else if (size === 0) {
			size = end - offset;
		}
		if (size < headerSize || offset + size > end) return null;
		boxes.push({ type, start: offset, headerSize, size });
		offset += size;
	}
	return boxes;
}

export function canRemuxMoov(
	moov: Uint8Array,
	maxKeyframeGapSeconds: number,
	fileSize?: number,
): boolean | null {
	if (!Number.isFinite(maxKeyframeGapSeconds) || maxKeyframeGapSeconds <= 0) {
		return null;
	}
	const top = readBoxesStrict(moov, 0, moov.byteLength);
	if (!top || top.length !== 1 || top[0]?.type !== "moov") return null;
	const root = top[0];
	const moovChildren = readBoxesStrict(
		moov,
		root.start + root.headerSize,
		root.start + root.size,
	);
	if (!moovChildren) return null;
	if (moovChildren.some((b) => b.type === "mvex" || b.type === "cmov")) {
		return null;
	}

	const view = new DataView(moov.buffer, moov.byteOffset, moov.byteLength);
	const mvhd = moovChildren.find((b) => b.type === "mvhd");
	let mvhdTimescale = 0;
	if (mvhd) {
		const body = mvhd.start + mvhd.headerSize;
		const bodySize = mvhd.size - mvhd.headerSize;
		if (bodySize < 1) return null;
		const version = moov[body];
		if (version === 0) {
			if (bodySize < 20) return null;
			mvhdTimescale = view.getUint32(body + 12);
		} else if (version === 1) {
			if (bodySize < 32) return null;
			mvhdTimescale = view.getUint32(body + 20);
		} else {
			return null;
		}
	}

	let videoTrack: { trakChildren: Box[]; mdiaChildren: Box[] } | null = null;
	for (const trak of moovChildren) {
		if (trak.type !== "trak") continue;
		const trakChildren = readBoxesStrict(
			moov,
			trak.start + trak.headerSize,
			trak.start + trak.size,
		);
		if (!trakChildren) return null;
		const mdia = trakChildren.find((b) => b.type === "mdia");
		if (!mdia) continue;
		const mdiaChildren = readBoxesStrict(
			moov,
			mdia.start + mdia.headerSize,
			mdia.start + mdia.size,
		);
		if (!mdiaChildren) return null;
		const hdlr = mdiaChildren.find((b) => b.type === "hdlr");
		if (!hdlr || hdlr.size - hdlr.headerSize < 12) return null;
		const handler = String.fromCharCode(
			...moov.subarray(
				hdlr.start + hdlr.headerSize + 8,
				hdlr.start + hdlr.headerSize + 12,
			),
		);
		if (handler !== "vide") continue;
		if (videoTrack !== null) return null;
		videoTrack = { trakChildren, mdiaChildren };
	}
	if (!videoTrack) return null;

	const mdhd = videoTrack.mdiaChildren.find((b) => b.type === "mdhd");
	if (!mdhd) return null;
	const mdhdBody = mdhd.start + mdhd.headerSize;
	const mdhdBodySize = mdhd.size - mdhd.headerSize;
	if (mdhdBodySize < 1) return null;
	const mdhdVersion = moov[mdhdBody];
	let timescale: number;
	if (mdhdVersion === 0) {
		if (mdhdBodySize < 20) return null;
		timescale = view.getUint32(mdhdBody + 12);
	} else if (mdhdVersion === 1) {
		if (mdhdBodySize < 32) return null;
		timescale = view.getUint32(mdhdBody + 20);
	} else {
		return null;
	}
	if (timescale === 0) return null;

	const minf = videoTrack.mdiaChildren.find((b) => b.type === "minf");
	if (!minf) return null;
	const minfChildren = readBoxesStrict(
		moov,
		minf.start + minf.headerSize,
		minf.start + minf.size,
	);
	if (!minfChildren) return null;
	const stbl = minfChildren.find((b) => b.type === "stbl");
	if (!stbl) return null;
	const stblChildren = readBoxesStrict(
		moov,
		stbl.start + stbl.headerSize,
		stbl.start + stbl.size,
	);
	if (!stblChildren) return null;

	const tables = new Map<string, Box>();
	for (const entry of stblChildren) {
		if (
			entry.type === "ctts" ||
			entry.type === "cslg" ||
			entry.type === "sdtp" ||
			entry.type === "stps" ||
			entry.type === "sgpd" ||
			entry.type === "sbgp" ||
			entry.type === "stz2"
		) {
			return null;
		}
		if (
			entry.type === "stsd" ||
			entry.type === "stsz" ||
			entry.type === "stts" ||
			entry.type === "stss" ||
			entry.type === "stsc" ||
			entry.type === "stco" ||
			entry.type === "co64"
		) {
			if (tables.has(entry.type)) return null;
			tables.set(entry.type, entry);
		}
	}

	const stsd = tables.get("stsd");
	if (!stsd || stsd.size - stsd.headerSize < 8) return null;
	if (view.getUint32(stsd.start + stsd.headerSize + 4) !== 1) return null;

	const stsz = tables.get("stsz");
	if (!stsz || stsz.size - stsz.headerSize < 12) return null;
	const stszBody = stsz.start + stsz.headerSize;
	const stszBodySize = stsz.size - stsz.headerSize;
	const uniformSize = view.getUint32(stszBody + 4);
	const sampleCount = view.getUint32(stszBody + 8);
	if (sampleCount === 0 || sampleCount > MAX_SAMPLES) return null;
	if (uniformSize === 0 && 12 + sampleCount * 4 > stszBodySize) return null;

	const stco = tables.get("stco");
	const co64 = tables.get("co64");
	if ((stco && co64) || (!stco && !co64)) return null;
	const chunkBox = (stco ?? co64) as Box;
	const chunkBody = chunkBox.start + chunkBox.headerSize;
	const chunkBodySize = chunkBox.size - chunkBox.headerSize;
	const chunkEntrySize = stco ? 4 : 8;
	if (chunkBodySize < 8) return null;
	const chunkCount = view.getUint32(chunkBody + 4);
	if (
		chunkCount === 0 ||
		chunkCount > MAX_SAMPLES ||
		8 + chunkCount * chunkEntrySize > chunkBodySize
	) {
		return null;
	}

	const stsc = tables.get("stsc");
	if (!stsc || stsc.size - stsc.headerSize < 8) return null;
	const stscBody = stsc.start + stsc.headerSize;
	const stscBodySize = stsc.size - stsc.headerSize;
	const stscEntries = view.getUint32(stscBody + 4);
	if (
		stscEntries === 0 ||
		stscEntries > MAX_SAMPLES ||
		8 + stscEntries * 12 > stscBodySize
	) {
		return null;
	}

	let mappedSamples = 0;
	let prevFirstChunk = 0;
	for (
		let entry = 0;
		entry < stscEntries && mappedSamples < sampleCount;
		entry++
	) {
		const firstChunk = view.getUint32(stscBody + 8 + entry * 12);
		const perChunk = view.getUint32(stscBody + 12 + entry * 12);
		const sampleDescIndex = view.getUint32(stscBody + 16 + entry * 12);
		if (entry === 0 && firstChunk !== 1) return null;
		if (firstChunk <= prevFirstChunk) return null;
		prevFirstChunk = firstChunk;
		if (firstChunk > chunkCount) break;
		if (sampleDescIndex !== 1) return null;
		const nextFirstChunk =
			entry + 1 < stscEntries
				? view.getUint32(stscBody + 8 + (entry + 1) * 12)
				: chunkCount + 1;
		if (nextFirstChunk <= firstChunk) return null;
		const lastChunk = Math.min(chunkCount, nextFirstChunk - 1);
		for (
			let chunk = firstChunk - 1;
			chunk < lastChunk && mappedSamples < sampleCount;
			chunk++
		) {
			let offset: number;
			if (stco) {
				offset = view.getUint32(chunkBody + 8 + chunk * 4);
			} else {
				const bigOffset = view.getBigUint64(chunkBody + 8 + chunk * 8);
				if (bigOffset > BigInt(Number.MAX_SAFE_INTEGER)) return null;
				offset = Number(bigOffset);
			}
			const countInChunk = Math.min(perChunk, sampleCount - mappedSamples);
			if (uniformSize > 0) {
				offset += countInChunk * uniformSize;
				mappedSamples += countInChunk;
			} else {
				for (let index = 0; index < countInChunk; index++) {
					const size = view.getUint32(stszBody + 12 + mappedSamples * 4);
					if (size === 0) return null;
					offset += size;
					mappedSamples++;
				}
			}
			if (!Number.isSafeInteger(offset)) return null;
			if (fileSize !== undefined && offset > fileSize) return null;
		}
	}
	if (mappedSamples !== sampleCount) return null;

	const stts = tables.get("stts");
	if (!stts || stts.size - stts.headerSize < 8) return null;
	const sttsBody = stts.start + stts.headerSize;
	const sttsBodySize = stts.size - stts.headerSize;
	const sttsEntries = view.getUint32(sttsBody + 4);
	if (
		sttsEntries === 0 ||
		sttsEntries > MAX_SAMPLES ||
		8 + sttsEntries * 8 > sttsBodySize
	) {
		return null;
	}

	// FFmpeg's H.264 parser derives keyframe flags from the bitstream when
	// stss is absent or empty, so fall back to ffprobe in both cases.
	const stss = tables.get("stss");
	if (!stss || stss.size - stss.headerSize < 8) return null;
	const stssBody = stss.start + stss.headerSize;
	const stssBodySize = stss.size - stss.headerSize;
	const stssEntries = view.getUint32(stssBody + 4);
	if (
		stssEntries === 0 ||
		stssEntries > sampleCount ||
		8 + stssEntries * 4 > stssBodySize
	) {
		return null;
	}
	let prevKeySample = 0;
	for (let index = 0; index < stssEntries; index++) {
		const sampleNum = view.getUint32(stssBody + 8 + index * 4);
		if (sampleNum <= prevKeySample || sampleNum > sampleCount) return null;
		prevKeySample = sampleNum;
	}

	let sampleIndex = 0;
	let ticks = 0;
	let lastSampleTicks = 0;
	let stssCursor = 0;
	let previousKeyTime = 0;
	let gapExceeded = false;
	let nearBoundary = false;

	for (let entry = 0; entry < sttsEntries; entry++) {
		const runCount = view.getUint32(sttsBody + 8 + entry * 8);
		const delta = view.getUint32(sttsBody + 12 + entry * 8);
		if (runCount === 0) continue;
		if (delta === 0 || delta > 0x7fffffff) return null;
		const runEnd = sampleIndex + runCount;
		if (runEnd > sampleCount) return null;
		while (stssCursor < stssEntries) {
			const keySample = view.getUint32(stssBody + 8 + stssCursor * 4) - 1;
			if (keySample >= runEnd) break;
			const keyTicks = ticks + (keySample - sampleIndex) * delta;
			if (!Number.isSafeInteger(keyTicks)) return null;
			const keyTime = Number((keyTicks / timescale).toFixed(6));
			const gap = keyTime - previousKeyTime;
			if (gap > maxKeyframeGapSeconds + KEYFRAME_GAP_BOUNDARY_EPSILON) {
				gapExceeded = true;
			} else if (
				Math.abs(gap - maxKeyframeGapSeconds) <= KEYFRAME_GAP_BOUNDARY_EPSILON
			) {
				nearBoundary = true;
			}
			previousKeyTime = keyTime;
			stssCursor++;
		}
		lastSampleTicks = ticks + (runCount - 1) * delta;
		ticks += runCount * delta;
		if (
			!Number.isSafeInteger(lastSampleTicks) ||
			!Number.isSafeInteger(ticks)
		) {
			return null;
		}
		sampleIndex = runEnd;
	}
	if (sampleIndex !== sampleCount || stssCursor !== stssEntries) return null;
	const lastTime = Number((lastSampleTicks / timescale).toFixed(6));
	const tailGap = lastTime - previousKeyTime;
	if (tailGap > maxKeyframeGapSeconds + KEYFRAME_GAP_BOUNDARY_EPSILON) {
		gapExceeded = true;
	} else if (
		Math.abs(tailGap - maxKeyframeGapSeconds) <= KEYFRAME_GAP_BOUNDARY_EPSILON
	) {
		nearBoundary = true;
	}

	const edtsBoxes = videoTrack.trakChildren.filter((b) => b.type === "edts");
	if (edtsBoxes.length > 1) return null;
	const edts = edtsBoxes[0];
	if (edts) {
		const edtsChildren = readBoxesStrict(
			moov,
			edts.start + edts.headerSize,
			edts.start + edts.size,
		);
		if (!edtsChildren) return null;
		const elstBoxes = edtsChildren.filter((b) => b.type === "elst");
		if (elstBoxes.length > 1) return null;
		const elst = elstBoxes[0];
		if (elst) {
			const body = elst.start + elst.headerSize;
			const bodySize = elst.size - elst.headerSize;
			if (bodySize < 8) return null;
			const version = moov[body];
			const entryCount = view.getUint32(body + 4);
			if (entryCount > 1) return null;
			if (entryCount === 1) {
				let segDur: bigint;
				let mediaTime: bigint;
				let rateInt: number;
				let rateFrac: number;
				if (version === 0) {
					if (bodySize < 20) return null;
					segDur = BigInt(view.getUint32(body + 8));
					mediaTime = BigInt(view.getInt32(body + 12));
					rateInt = view.getInt16(body + 16);
					rateFrac = view.getInt16(body + 18);
				} else if (version === 1) {
					if (bodySize < 28) return null;
					segDur = view.getBigUint64(body + 8);
					mediaTime = view.getBigInt64(body + 16);
					rateInt = view.getInt16(body + 24);
					rateFrac = view.getInt16(body + 26);
				} else {
					return null;
				}
				if (mediaTime !== 0n || rateInt !== 1 || rateFrac !== 0) return null;
				if (segDur !== 0n) {
					if (mvhdTimescale === 0) return null;
					const coversTrack =
						segDur * BigInt(timescale) >= BigInt(ticks) * BigInt(mvhdTimescale);
					const coversLastSample =
						segDur <= BigInt(Number.MAX_SAFE_INTEGER) &&
						Number(segDur) / mvhdTimescale > lastSampleTicks / timescale + 1e-3;
					if (!coversTrack && !coversLastSample) return null;
				}
			}
		}
	}

	if (gapExceeded) return false;
	if (nearBoundary) return null;
	return true;
}

/**
 * Byte range covering every sample a decoder needs for [from, to] seconds:
 * back to the keyframe at or before `from`, forward through `to`.
 */
export function byteRangeFor(index: TrackIndex, from: number, to: number) {
	const count = index.times.length;
	if (count === 0) return null;
	// Last keyframe at or before `from`. Planning calls this once per 2 s span
	// per source file, so a linear scan was O(keyframes) each time (~0.5 s of
	// planning for a 2 h export).
	let low = 0;
	let high = index.keyframes.length - 1;
	let first = 0;
	while (low <= high) {
		const middle = (low + high) >> 1;
		const key = index.keyframes[middle] ?? 0;
		if ((index.times[key] ?? 0) <= from) {
			first = key;
			low = middle + 1;
		} else {
			high = middle - 1;
		}
	}
	let last = count - 1;
	for (let sample = first; sample < count; sample++) {
		if ((index.times[sample] ?? 0) > to) {
			last = sample;
			break;
		}
	}
	let start = Number.POSITIVE_INFINITY;
	let end = 0;
	for (let sample = first; sample <= last; sample++) {
		const offset = index.offsets[sample] ?? 0;
		start = Math.min(start, offset);
		end = Math.max(end, offset + (index.sizes[sample] ?? 0));
	}
	return { start, end };
}

// ---------------------------------------------------------------- writer ---

class Writer {
	private chunks: Uint8Array[] = [];
	length = 0;

	bytes(value: Uint8Array) {
		this.chunks.push(value);
		this.length += value.byteLength;
	}

	u8(value: number) {
		this.bytes(Uint8Array.of(value & 0xff));
	}

	u16(value: number) {
		const buffer = new Uint8Array(2);
		new DataView(buffer.buffer).setUint16(0, value);
		this.bytes(buffer);
	}

	u32(value: number) {
		const buffer = new Uint8Array(4);
		new DataView(buffer.buffer).setUint32(0, value >>> 0);
		this.bytes(buffer);
	}

	u64(value: number) {
		const buffer = new Uint8Array(8);
		new DataView(buffer.buffer).setBigUint64(0, BigInt(value));
		this.bytes(buffer);
	}

	i16(value: number) {
		const buffer = new Uint8Array(2);
		new DataView(buffer.buffer).setInt16(0, value);
		this.bytes(buffer);
	}

	ascii(value: string) {
		this.bytes(new TextEncoder().encode(value));
	}

	zeros(count: number) {
		this.bytes(new Uint8Array(count));
	}

	finish() {
		const out = new Uint8Array(this.length);
		let offset = 0;
		for (const chunk of this.chunks) {
			out.set(chunk, offset);
			offset += chunk.byteLength;
		}
		return out;
	}
}

export function box(type: string, ...parts: Uint8Array[]) {
	const writer = new Writer();
	const length = parts.reduce((sum, part) => sum + part.byteLength, 8);
	writer.u32(length);
	writer.ascii(type);
	for (const part of parts) writer.bytes(part);
	return writer.finish();
}

export function fullBox(
	type: string,
	version: number,
	flags: number,
	...parts: Uint8Array[]
) {
	const header = new Writer();
	header.u8(version);
	header.u8(flags >> 16);
	header.u16(flags & 0xffff);
	return box(type, header.finish(), ...parts);
}

export function build(fn: (writer: Writer) => void) {
	const writer = new Writer();
	fn(writer);
	return writer.finish();
}

export const MATRIX = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000];

/** Annex B SPS/PPS -> avcC. */
export function avcC(annexB: Uint8Array) {
	const nals: Uint8Array[] = [];
	let index = 0;
	const starts: [number, number][] = [];
	while (index + 3 <= annexB.length) {
		if (annexB[index] === 0 && annexB[index + 1] === 0) {
			if (annexB[index + 2] === 1) {
				starts.push([index, 3]);
				index += 3;
				continue;
			}
			if (annexB[index + 2] === 0 && annexB[index + 3] === 1) {
				starts.push([index, 4]);
				index += 4;
				continue;
			}
		}
		index++;
	}
	for (let position = 0; position < starts.length; position++) {
		const [start, prefix] = starts[position] as [number, number];
		const end = starts[position + 1]?.[0] ?? annexB.length;
		nals.push(annexB.subarray(start + prefix, end));
	}
	const sps = nals.filter((nal) => ((nal[0] ?? 0) & 0x1f) === 7);
	const pps = nals.filter((nal) => ((nal[0] ?? 0) & 0x1f) === 8);
	const first = sps[0];
	if (!first) throw new Error("no SPS in encoder extradata");
	return build((writer) => {
		writer.u8(1);
		writer.u8(first[1] ?? 0);
		writer.u8(first[2] ?? 0);
		writer.u8(first[3] ?? 0);
		writer.u8(0xff);
		writer.u8(0xe0 | sps.length);
		for (const nal of sps) {
			writer.u16(nal.length);
			writer.bytes(nal);
		}
		writer.u8(pps.length);
		for (const nal of pps) {
			writer.u16(nal.length);
			writer.bytes(nal);
		}
		const profile = first[1] ?? 0;
		if ([100, 110, 122, 144].includes(profile)) {
			writer.u8(0xfc | 1);
			writer.u8(0xf8);
			writer.u8(0xf8);
			writer.u8(0);
		}
	});
}

export function esds(asc: Uint8Array, bitrate: number) {
	const descriptor = (tag: number, body: Uint8Array) =>
		build((writer) => {
			writer.u8(tag);
			writer.u8(0x80);
			writer.u8(0x80);
			writer.u8(0x80);
			writer.u8(body.length);
			writer.bytes(body);
		});
	const decoderSpecific = descriptor(0x05, asc);
	const decoderConfig = descriptor(
		0x04,
		build((writer) => {
			writer.u8(0x40);
			writer.u8(0x15);
			writer.u8(0);
			writer.u16(0);
			writer.u32(bitrate);
			writer.u32(bitrate);
			writer.bytes(decoderSpecific);
		}),
	);
	const sl = descriptor(0x06, Uint8Array.of(2));
	const es = descriptor(
		0x03,
		build((writer) => {
			writer.u16(2);
			writer.u8(0);
			writer.bytes(decoderConfig);
			writer.bytes(sl);
		}),
	);
	return fullBox("esds", 0, 0, es);
}

/** Consecutive runs of samples in the file ("chunks" in MP4 terms). */
export type Run = { first: number; count: number; offset: number };

export type TrackTable = {
	sizes: Uint32Array;
	runs: Run[];
};

function sampleTable(
	table: TrackTable,
	stsd: Uint8Array,
	stts: [number, number][],
	sync: Uint32Array | null,
) {
	const parts: Uint8Array[] = [stsd];
	parts.push(
		fullBox(
			"stts",
			0,
			0,
			build((writer) => {
				writer.u32(stts.length);
				for (const [count, delta] of stts) {
					writer.u32(count);
					writer.u32(delta);
				}
			}),
		),
	);
	if (sync) {
		parts.push(
			fullBox(
				"stss",
				0,
				0,
				build((writer) => {
					writer.u32(sync.length);
					for (const sample of sync) writer.u32(sample + 1);
				}),
			),
		);
	}
	const stsc: [number, number][] = [];
	table.runs.forEach((run, index) => {
		const last = stsc[stsc.length - 1];
		if (!last || last[1] !== run.count) stsc.push([index + 1, run.count]);
	});
	parts.push(
		fullBox(
			"stsc",
			0,
			0,
			build((writer) => {
				writer.u32(stsc.length);
				for (const [firstChunk, count] of stsc) {
					writer.u32(firstChunk);
					writer.u32(count);
					writer.u32(1);
				}
			}),
		),
	);
	const sampleSizes = new Uint8Array(8 + table.sizes.length * 4);
	const sampleSizesView = new DataView(sampleSizes.buffer);
	sampleSizesView.setUint32(4, table.sizes.length);
	table.sizes.forEach((size, index) => {
		sampleSizesView.setUint32(8 + index * 4, size);
	});
	parts.push(fullBox("stsz", 0, 0, sampleSizes));
	parts.push(
		fullBox(
			"co64",
			0,
			0,
			build((writer) => {
				writer.u32(table.runs.length);
				for (const run of table.runs) writer.u64(run.offset);
			}),
		),
	);
	return box("stbl", ...parts);
}

export function dinf() {
	return box(
		"dinf",
		fullBox(
			"dref",
			0,
			0,
			build((writer) => writer.u32(1)),
			fullBox("url ", 0, 1),
		),
	);
}

export const tkhd = (
	id: number,
	duration: number,
	audio: boolean,
	width: number,
	height: number,
) =>
	fullBox(
		"tkhd",
		0,
		3,
		build((writer) => {
			writer.u32(0);
			writer.u32(0);
			writer.u32(id);
			writer.u32(0);
			writer.u32(duration);
			writer.zeros(8);
			writer.u16(0);
			writer.u16(audio ? 1 : 0);
			writer.u16(audio ? 0x100 : 0);
			writer.u16(0);
			for (const value of MATRIX) writer.u32(value);
			writer.u32(audio ? 0 : width << 16);
			writer.u32(audio ? 0 : height << 16);
		}),
	);

export const mdhd = (timescale: number, duration: number) =>
	fullBox(
		"mdhd",
		0,
		0,
		build((writer) => {
			writer.u32(0);
			writer.u32(0);
			writer.u32(timescale);
			writer.u32(duration);
			writer.u16(0x55c4);
			writer.u16(0);
		}),
	);

export const hdlr = (type: string, name: string) =>
	fullBox(
		"hdlr",
		0,
		0,
		build((writer) => {
			writer.u32(0);
			writer.ascii(type);
			writer.zeros(12);
			writer.ascii(name);
			writer.u8(0);
		}),
	);

export const avc1 = (width: number, height: number, avcCBytes: Uint8Array) =>
	box(
		"avc1",
		build((writer) => {
			writer.zeros(6);
			writer.u16(1);
			writer.zeros(16);
			writer.u16(width);
			writer.u16(height);
			writer.u32(0x480000);
			writer.u32(0x480000);
			writer.u32(0);
			writer.u16(1);
			writer.zeros(32);
			writer.u16(0x18);
			writer.i16(-1);
		}),
		box("avcC", avcCBytes),
		box(
			"colr",
			build((writer) => {
				writer.ascii("nclx");
				writer.u16(1);
				writer.u16(1);
				writer.u16(1);
				writer.u8(0);
			}),
		),
		box(
			"pasp",
			build((writer) => {
				writer.u32(1);
				writer.u32(1);
			}),
		),
	);

export const mp4a = (asc: Uint8Array) =>
	box(
		"mp4a",
		build((writer) => {
			writer.zeros(6);
			writer.u16(1);
			writer.zeros(8);
			writer.u16(2);
			writer.u16(16);
			writer.zeros(4);
			writer.u32(48000 << 16);
		}),
		esds(asc, 320_000),
	);

export type HeaderInput = {
	width: number;
	height: number;
	fps: number;
	video: TrackTable & { keyframes: Uint32Array; avcC: Uint8Array };
	audio:
		| (TrackTable & { asc: Uint8Array; totalSamples: number; priming: number })
		| null;
	/** Bytes of media data that follow the header (sum of all chunk parts). */
	payloadSize: number;
	/** Pad the header to at least this many bytes (S3's 5 MiB part minimum). */
	minimumSize: number;
};

/**
 * ftyp + moov + free padding + mdat header. Run offsets in `input` are
 * relative to the start of the mdat payload; they are rebased here.
 */
export function buildHeader(input: HeaderInput) {
	const videoTimescale = input.fps * 1000;
	const frameCount = input.video.sizes.length;
	const videoDuration = frameCount * 1000;
	const durationMs = Math.round((frameCount / input.fps) * 1000);

	const make = (headerSize: number) => {
		const rebase = (runs: Run[]) =>
			runs.map((run) => ({ ...run, offset: run.offset + headerSize }));
		const ftyp = box(
			"ftyp",
			build((writer) => {
				writer.ascii("isom");
				writer.u32(0x200);
				writer.ascii("isomiso2avc1mp41");
			}),
		);
		const mvhd = fullBox(
			"mvhd",
			0,
			0,
			build((writer) => {
				writer.u32(0);
				writer.u32(0);
				writer.u32(1000);
				writer.u32(durationMs);
				writer.u32(0x10000);
				writer.u16(0x100);
				writer.zeros(10);
				for (const value of MATRIX) writer.u32(value);
				writer.zeros(24);
				writer.u32(input.audio ? 3 : 2);
			}),
		);
		const videoTrak = box(
			"trak",
			tkhd(1, durationMs, false, input.width, input.height),
			box(
				"mdia",
				mdhd(videoTimescale, videoDuration),
				hdlr("vide", "VideoHandler"),
				box(
					"minf",
					fullBox("vmhd", 0, 1, new Uint8Array(8)),
					dinf(),
					sampleTable(
						{ sizes: input.video.sizes, runs: rebase(input.video.runs) },
						fullBox(
							"stsd",
							0,
							0,
							build((writer) => writer.u32(1)),
							avc1(input.width, input.height, input.video.avcC),
						),
						[[frameCount, 1000]],
						input.video.keyframes,
					),
				),
			),
		);

		const tracks = [videoTrak];
		if (input.audio) {
			const audio = input.audio;
			const packets = audio.sizes.length;
			const mediaDuration = packets * 1024;
			// Skip the encoder's priming samples and trim the padded tail, like
			// ffmpeg's MP4 muxer does for AAC.
			const elst = box(
				"edts",
				fullBox(
					"elst",
					0,
					0,
					build((writer) => {
						writer.u32(1);
						writer.u32(Math.round((audio.totalSamples / 48000) * 1000));
						writer.u32(audio.priming);
						writer.u16(1);
						writer.u16(0);
					}),
				),
			);
			tracks.push(
				box(
					"trak",
					tkhd(2, Math.round((audio.totalSamples / 48000) * 1000), true, 0, 0),
					elst,
					box(
						"mdia",
						mdhd(48000, mediaDuration),
						hdlr("soun", "SoundHandler"),
						box(
							"minf",
							fullBox("smhd", 0, 0, new Uint8Array(4)),
							dinf(),
							sampleTable(
								{ sizes: audio.sizes, runs: rebase(audio.runs) },
								fullBox(
									"stsd",
									0,
									0,
									build((writer) => writer.u32(1)),
									mp4a(audio.asc),
								),
								[[packets, 1024]],
								null,
							),
						),
					),
				),
			);
		}
		const moov = box("moov", mvhd, ...tracks);
		return { ftyp, moov };
	};

	// The moov's size doesn't depend on the offsets (co64 is fixed width), so
	// measure once, then lay out: ftyp, moov, free padding only when a minimum
	// size asks for it, 16-byte mdat header.
	const probe = make(0);
	const bare = probe.ftyp.byteLength + probe.moov.byteLength + 16;
	const headerSize =
		input.minimumSize <= bare ? bare : Math.max(input.minimumSize, bare + 8);
	const final = make(headerSize);
	const freeSize =
		headerSize - final.ftyp.byteLength - final.moov.byteLength - 16;
	const free = new Uint8Array(freeSize);
	if (freeSize > 0) {
		new DataView(free.buffer).setUint32(0, freeSize);
		free.set(new TextEncoder().encode("free"), 4);
	}
	const mdat = new Uint8Array(16);
	const mdatView = new DataView(mdat.buffer);
	mdatView.setUint32(0, 1);
	mdat.set(new TextEncoder().encode("mdat"), 4);
	mdatView.setBigUint64(8, BigInt(16 + input.payloadSize));
	const out = new Uint8Array(headerSize);
	let offset = 0;
	for (const part of [final.ftyp, final.moov, free, mdat]) {
		out.set(part, offset);
		offset += part.byteLength;
	}
	if (offset !== headerSize) throw new Error("header layout mismatch");
	return out;
}
