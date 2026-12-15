import { describe, expect, test } from "bun:test";
import {
	ANNEX_B_PARAMETER_SETS,
	child,
	parseBoxes,
	u32,
	u64,
} from "./boxes.test-util";
import {
	avcC,
	buildHeader,
	byteRangeFor,
	canRemuxMoov,
	indexVideoTrack,
	type TrackIndex,
} from "./mp4";

function syntheticIndex(samples: number, gop: number): TrackIndex {
	const times = new Float64Array(samples);
	const offsets = new Float64Array(samples);
	const sizes = new Uint32Array(samples);
	const keyframes: number[] = [];
	let offset = 48;
	for (let sample = 0; sample < samples; sample++) {
		times[sample] = sample / 30 + (sample % 7) * 0.0001;
		sizes[sample] = 1000 + ((sample * 7919) % 5000);
		offsets[sample] = offset;
		offset += sizes[sample] ?? 0;
		if (sample % gop === 0) keyframes.push(sample);
	}
	return {
		timescale: 30_000,
		times,
		offsets,
		sizes,
		keyframes: Uint32Array.from(keyframes),
	};
}

// The linear scan byteRangeFor used before the binary search.
function referenceRange(index: TrackIndex, from: number, to: number) {
	const count = index.times.length;
	let first = 0;
	for (const key of index.keyframes) {
		if ((index.times[key] ?? 0) <= from) first = key;
		else break;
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

describe("byteRangeFor", () => {
	test("matches a linear scan across the whole file", () => {
		const index = syntheticIndex(6000, 21);
		for (let from = -1; from < 205; from += 0.37) {
			for (const span of [0, 0.5, 2, 9]) {
				expect(byteRangeFor(index, from, from + span)).toEqual(
					referenceRange(index, from, from + span),
				);
			}
		}
	});

	test("starts at the keyframe at or before the requested time", () => {
		const index = syntheticIndex(300, 30);
		const range = byteRangeFor(index, 2.5, 2.6);
		expect(range?.start).toBe(index.offsets[60]);
	});

	test("an empty track has no range", () => {
		expect(
			byteRangeFor(
				{
					timescale: 1,
					times: new Float64Array(),
					offsets: new Float64Array(),
					sizes: new Uint32Array(),
					keyframes: new Uint32Array(),
				},
				0,
				1,
			),
		).toBeNull();
	});
});

describe("buildHeader", () => {
	test("lays out ftyp, moov, padding and a 64-bit mdat header", () => {
		const videoSizes = Uint32Array.of(0x01020304, 0x80000000, 300);
		const audioSizes = Uint32Array.of(10, 20);
		const videoBytes = videoSizes.reduce((sum, size) => sum + size, 0);
		const payloadSize = videoBytes + 30;
		const header = buildHeader({
			width: 1920,
			height: 1080,
			fps: 30,
			video: {
				sizes: videoSizes,
				runs: [{ first: 0, count: 3, offset: 0 }],
				keyframes: Uint32Array.from([0]),
				avcC: avcC(ANNEX_B_PARAMETER_SETS),
			},
			audio: {
				sizes: audioSizes,
				runs: [{ first: 0, count: 2, offset: videoBytes }],
				asc: Uint8Array.of(0x11, 0x90),
				totalSamples: 1024,
				priming: 1024,
			},
			payloadSize,
			minimumSize: 64 * 1024,
		});
		expect(header.byteLength).toBe(64 * 1024);
		const boxes = parseBoxes(header);
		expect(boxes.map((box) => box.type)).toEqual([
			"ftyp",
			"moov",
			"free",
			"mdat",
		]);
		const mdat = boxes[3];
		expect(u32(header, mdat?.start ?? 0)).toBe(1);
		expect(u64(header, (mdat?.start ?? 0) + 8)).toBe(16 + payloadSize);
		const moov = boxes[1];
		if (!moov) throw new Error("no moov");
		const traks = parseBoxes(moov.body).filter((box) => box.type === "trak");
		expect(traks).toHaveLength(2);
		for (const [index, sizes] of [videoSizes, audioSizes].entries()) {
			const stbl = child(
				child(child(traks[index] ?? moov, "mdia") ?? moov, "minf") ?? moov,
				"stbl",
			);
			const stsz = stbl && child(stbl, "stsz");
			if (!stsz) throw new Error("no sample sizes");
			expect(stsz.body.byteLength).toBe(12 + sizes.length * 4);
			expect(u32(stsz.body, 4)).toBe(0);
			expect(u32(stsz.body, 8)).toBe(sizes.length);
			expect(sizes.map((_, sample) => u32(stsz.body, 12 + sample * 4))).toEqual(
				sizes,
			);
			const co64 = stbl && child(stbl, "co64");
			expect(co64 && u64(co64.body, 8)).toBe(
				header.byteLength + (index === 0 ? 0 : videoBytes),
			);
		}
	});
});

describe("indexVideoTrack", () => {
	const u32s = (...values: number[]) => {
		const bytes = new Uint8Array(values.length * 4);
		const view = new DataView(bytes.buffer);
		for (const [index, value] of values.entries()) {
			view.setUint32(index * 4, value);
		}
		return bytes;
	};
	const box = (type: string, ...payloads: Uint8Array[]) => {
		const size = 8 + payloads.reduce((sum, part) => sum + part.byteLength, 0);
		const bytes = new Uint8Array(size);
		new DataView(bytes.buffer).setUint32(0, size);
		bytes.set(new TextEncoder().encode(type), 4);
		let offset = 8;
		for (const part of payloads) {
			bytes.set(part, offset);
			offset += part.byteLength;
		}
		return bytes;
	};
	const track = (tables: Partial<Record<string, Uint8Array>>) =>
		box(
			"moov",
			box(
				"trak",
				box(
					"mdia",
					box("mdhd", u32s(0, 0, 0, 30, 0, 0)),
					box("hdlr", u32s(0, 0), new TextEncoder().encode("vide")),
					box(
						"minf",
						box(
							"stbl",
							...Object.entries({
								stsz: box("stsz", u32s(0, 0, 3, 10, 20, 30)),
								stts: box("stts", u32s(0, 1, 3, 1)),
								stco: box("stco", u32s(0, 1, 1000)),
								stsc: box("stsc", u32s(0, 1, 1, 3, 1)),
								stss: box("stss", u32s(0, 1, 1)),
								...tables,
							}).map(([, bytes]) => bytes as Uint8Array),
						),
					),
				),
			),
		);

	test("indexes sizes, offsets, times and keyframes", () => {
		const index = indexVideoTrack(track({}));
		expect([...index.sizes]).toEqual([10, 20, 30]);
		expect([...index.offsets]).toEqual([1000, 1010, 1030]);
		expect([...index.times]).toEqual([0, 1 / 30, 2 / 30]);
		expect([...index.keyframes]).toEqual([0]);
	});

	test.each([
		[
			"a uniform sample size with a huge count",
			"video samples",
			{ stsz: box("stsz", u32s(0, 10, 0xffffffff)) },
		],
		[
			"a sample table shorter than its count",
			"stsz lists more entries",
			{ stsz: box("stsz", u32s(0, 0, 1000, 10)) },
		],
		[
			"a chunk offset table shorter than its count",
			"stco lists more entries",
			{ stco: box("stco", u32s(0, 0x7fffffff, 1000)) },
		],
		[
			"a sync sample table shorter than its count",
			"stss lists more entries",
			{ stss: box("stss", u32s(0, 50, 1)) },
		],
	])("rejects %s", (_, message, tables) => {
		expect(() => indexVideoTrack(track(tables))).toThrow(message);
	});

	test("a sample-to-chunk run past the offset table ends at the last chunk", () => {
		const index = indexVideoTrack(
			track({ stsc: box("stsc", u32s(0, 2, 1, 1, 1, 0xfffffff0, 1, 1)) }),
		);
		expect(index.offsets[0]).toBe(1000);
	});
});

describe("canRemuxMoov", () => {
	const u32s = (...values: number[]) => {
		const bytes = new Uint8Array(values.length * 4);
		const view = new DataView(bytes.buffer);
		for (const [index, value] of values.entries()) {
			view.setUint32(index * 4, value >>> 0);
		}
		return bytes;
	};
	const u64s = (...values: bigint[]) => {
		const bytes = new Uint8Array(values.length * 8);
		const view = new DataView(bytes.buffer);
		for (const [index, value] of values.entries()) {
			view.setBigUint64(index * 8, value);
		}
		return bytes;
	};
	const rawBox = (type: string, ...payloads: Uint8Array[]) => {
		const size = 8 + payloads.reduce((sum, part) => sum + part.byteLength, 0);
		const bytes = new Uint8Array(size);
		new DataView(bytes.buffer).setUint32(0, size);
		bytes.set(new TextEncoder().encode(type), 4);
		let offset = 8;
		for (const part of payloads) {
			bytes.set(part, offset);
			offset += part.byteLength;
		}
		return bytes;
	};
	const makeElst = (
		entries: {
			segDur: number;
			mediaTime: number;
			rateInt?: number;
			rateFrac?: number;
		}[],
	) => {
		const payload = new Uint8Array(8 + entries.length * 12);
		const view = new DataView(payload.buffer);
		view.setUint32(4, entries.length);
		for (const [index, entry] of entries.entries()) {
			const base = 8 + index * 12;
			view.setUint32(base, entry.segDur);
			view.setInt32(base + 4, entry.mediaTime);
			view.setInt16(base + 8, entry.rateInt ?? 1);
			view.setInt16(base + 10, entry.rateFrac ?? 0);
		}
		return rawBox("edts", rawBox("elst", payload));
	};
	const makeMoov = (
		options: {
			timescale?: number;
			mvhdTimescale?: number;
			sampleCount?: number;
			sampleSize?: number;
			stts?: [number, number][];
			stss?: number[] | null;
			stco?: number[];
			co64?: bigint[];
			stsc?: [number, number, number][];
			stsdCount?: number;
			extraStbl?: Uint8Array[];
			extraMoov?: Uint8Array[];
			edts?: Uint8Array;
			audioFirst?: boolean;
			secondVideo?: boolean;
			overrides?: Partial<Record<string, Uint8Array | null>>;
		} = {},
	) => {
		const sampleCount = options.sampleCount ?? 150;
		const sampleSize = options.sampleSize ?? 100;
		const sttsEntries = options.stts ?? [[sampleCount, 1]];
		const stssEntries =
			options.stss === undefined ? [1, 61, 121] : options.stss;
		const stscEntries = options.stsc ?? [[1, sampleCount, 1]];
		const stblMap: Record<string, Uint8Array | null> = {
			stsd: rawBox("stsd", u32s(0, options.stsdCount ?? 1)),
			stsz: rawBox("stsz", u32s(0, sampleSize, sampleCount)),
			stts: rawBox("stts", u32s(0, sttsEntries.length, ...sttsEntries.flat())),
			stss:
				stssEntries === null
					? null
					: rawBox("stss", u32s(0, stssEntries.length, ...stssEntries)),
			stsc: rawBox("stsc", u32s(0, stscEntries.length, ...stscEntries.flat())),
			stco: options.co64
				? null
				: rawBox(
						"stco",
						u32s(
							0,
							(options.stco ?? [1000]).length,
							...(options.stco ?? [1000]),
						),
					),
			co64: options.co64
				? rawBox("co64", u32s(0, options.co64.length), u64s(...options.co64))
				: null,
			...options.overrides,
		};
		const stblParts = [
			...Object.values(stblMap).filter(
				(part): part is Uint8Array => part !== null,
			),
			...(options.extraStbl ?? []),
		];
		const videoTrak = rawBox(
			"trak",
			...(options.edts ? [options.edts] : []),
			rawBox(
				"mdia",
				rawBox("mdhd", u32s(0, 0, 0, options.timescale ?? 30, sampleCount, 0)),
				rawBox("hdlr", u32s(0, 0), new TextEncoder().encode("vide")),
				rawBox("minf", rawBox("stbl", ...stblParts)),
			),
		);
		const audioTrak = rawBox(
			"trak",
			makeElst([{ segDur: 5000, mediaTime: 1024 }]),
			rawBox(
				"mdia",
				rawBox("mdhd", u32s(0, 0, 0, 48000, 48000, 0)),
				rawBox("hdlr", u32s(0, 0), new TextEncoder().encode("soun")),
				rawBox("minf", rawBox("stbl", rawBox("sgpd", u32s(0, 0)))),
			),
		);
		const traks: Uint8Array[] = [];
		if (options.audioFirst) traks.push(audioTrak);
		traks.push(videoTrak);
		if (options.secondVideo) traks.push(videoTrak);
		return rawBox(
			"moov",
			rawBox("mvhd", u32s(0, 0, 0, options.mvhdTimescale ?? 1000, 5000, 0)),
			...traks,
			...(options.extraMoov ?? []),
		);
	};

	test("accepts valid remuxable tracks including identity elst, co64, and audio-first layout", () => {
		expect(canRemuxMoov(makeMoov(), 4, 100_000)).toBe(true);
		expect(
			canRemuxMoov(
				makeMoov({
					edts: makeElst([{ segDur: 5000, mediaTime: 0 }]),
					audioFirst: true,
				}),
				4,
				100_000,
			),
		).toBe(true);
		expect(
			canRemuxMoov(
				makeMoov({
					edts: makeElst([{ segDur: 0, mediaTime: 0 }]),
					co64: [2048n],
				}),
				4,
				100_000,
			),
		).toBe(true);
	});

	test("rejects keyframe gaps larger than the threshold at start, middle, or tail", () => {
		expect(
			canRemuxMoov(makeMoov({ sampleCount: 300, stss: [1] }), 4, 100_000),
		).toBe(false);
		expect(
			canRemuxMoov(makeMoov({ sampleCount: 300, stss: [1, 151] }), 4, 100_000),
		).toBe(false);
		expect(
			canRemuxMoov(
				makeMoov({ sampleCount: 300, stss: [151, 211] }),
				4,
				100_000,
			),
		).toBe(false);
	});

	test("falls back to ffprobe on boundary gaps and non-trivial MP4 structures", () => {
		expect(
			canRemuxMoov(makeMoov({ sampleCount: 240, stss: [1, 121] }), 4, 100_000),
		).toBeNull();
		expect(
			canRemuxMoov(makeMoov({ extraMoov: [rawBox("mvex", u32s(0))] }), 4),
		).toBeNull();
		expect(
			canRemuxMoov(makeMoov({ extraMoov: [rawBox("cmov", u32s(0))] }), 4),
		).toBeNull();
		for (const type of [
			"ctts",
			"cslg",
			"sdtp",
			"stps",
			"sgpd",
			"sbgp",
			"stz2",
		]) {
			expect(
				canRemuxMoov(makeMoov({ extraStbl: [rawBox(type, u32s(0))] }), 4),
			).toBeNull();
		}
		expect(canRemuxMoov(makeMoov({ stss: null }), 4)).toBeNull();
		expect(canRemuxMoov(makeMoov({ stss: [] }), 4)).toBeNull();
		expect(canRemuxMoov(makeMoov({ secondVideo: true }), 4)).toBeNull();
		expect(canRemuxMoov(makeMoov({ stsdCount: 2 }), 4)).toBeNull();
		expect(
			canRemuxMoov(
				makeMoov({ edts: makeElst([{ segDur: 5000, mediaTime: 30 }]) }),
				4,
			),
		).toBeNull();
		expect(
			canRemuxMoov(
				makeMoov({
					edts: makeElst([
						{ segDur: 1000, mediaTime: -1 },
						{ segDur: 4000, mediaTime: 0 },
					]),
				}),
				4,
			),
		).toBeNull();
		expect(
			canRemuxMoov(
				makeMoov({ edts: makeElst([{ segDur: 3000, mediaTime: 0 }]) }),
				4,
			),
		).toBeNull();
		expect(
			canRemuxMoov(
				makeMoov({
					edts: makeElst([{ segDur: 5000, mediaTime: 0, rateInt: 2 }]),
				}),
				4,
			),
		).toBeNull();
		expect(canRemuxMoov(makeMoov(), 4, 5000)).toBeNull();
	});

	test("returns null safely on hostile and malformed boxes without throwing", () => {
		expect(canRemuxMoov(makeMoov({ timescale: 0 }), 4)).toBeNull();
		expect(canRemuxMoov(makeMoov({ stts: [[150, 0]] }), 4)).toBeNull();
		expect(canRemuxMoov(makeMoov({ stts: [[150, 0x80000001]] }), 4)).toBeNull();
		expect(canRemuxMoov(makeMoov({ stts: [[100, 1]] }), 4)).toBeNull();
		expect(canRemuxMoov(makeMoov({ stss: [0] }), 4)).toBeNull();
		expect(canRemuxMoov(makeMoov({ stss: [1, 151] }), 4)).toBeNull();
		expect(canRemuxMoov(makeMoov({ stss: [61, 1] }), 4)).toBeNull();
		expect(canRemuxMoov(makeMoov({ stss: [1, 1] }), 4)).toBeNull();
		expect(
			canRemuxMoov(
				makeMoov({
					overrides: { stsz: rawBox("stsz", u32s(0, 10, 0xffffffff)) },
				}),
				4,
			),
		).toBeNull();
		expect(
			canRemuxMoov(
				makeMoov({ overrides: { stsz: rawBox("stsz", u32s(0, 0, 150, 10)) } }),
				4,
			),
		).toBeNull();
		expect(
			canRemuxMoov(makeMoov({ sampleCount: 0, stts: [], stss: [] }), 4),
		).toBeNull();
		expect(
			canRemuxMoov(
				makeMoov({
					overrides: { stco: rawBox("stco", u32s(0, 0x7fffffff, 1000)) },
				}),
				4,
			),
		).toBeNull();
		expect(
			canRemuxMoov(
				makeMoov({
					overrides: { stsc: rawBox("stsc", u32s(0, 1, 2, 150, 1)) },
				}),
				4,
			),
		).toBeNull();
		const valid = makeMoov();
		expect(canRemuxMoov(valid.subarray(0, valid.byteLength - 4), 4)).toBeNull();
		const tinyHeader = new Uint8Array([0, 0, 0, 4, 0x6d, 0x6f, 0x6f, 0x76]);
		expect(canRemuxMoov(tinyHeader, 4)).toBeNull();
		const huge64 = new Uint8Array(16);
		new DataView(huge64.buffer).setUint32(0, 1);
		huge64.set(new TextEncoder().encode("moov"), 4);
		new DataView(huge64.buffer).setBigUint64(8, 0xffffffffffffffffn);
		expect(canRemuxMoov(huge64, 4)).toBeNull();
	});

	test("falls back on low-timescale elst durations that FFmpeg rounds down to drop the last sample", () => {
		const moov = makeMoov({
			timescale: 30,
			mvhdTimescale: 1000,
			sampleCount: 122,
			stts: [[122, 1]],
			stss: [1],
			edts: makeElst([{ segDur: 4035, mediaTime: 0 }]),
		});
		expect(canRemuxMoov(moov, 4)).toBeNull();
	});
});
