import { describe, expect, it } from "vitest";
import { getMp4Trim, readMp4Presentation } from "@/lib/mp4-presentation";
import { box } from "../fixtures/fmp4";

const words = (...values: number[]) => {
	const data = new Uint8Array(values.length * 4);
	const view = new DataView(data.buffer);
	values.forEach((v, i) => {
		view.setUint32(i * 4, v);
	});
	return data;
};

const movieHeader = box("mvhd", words(0, 0, 0, 1000));

const movieTrack = (
	id: number,
	kind: string,
	...entries: [number, number][]
) => {
	const track = box("tkhd", words(0, 0, 0, id));
	const handler = box(
		"mdia",
		box("hdlr", words(0, 0), new TextEncoder().encode(kind)),
	);
	const edits = entries.length
		? [
				box(
					"edts",
					box(
						"elst",
						words(0, entries.length),
						...entries.map(([length, start]) => words(length, start, 65536)),
					),
				),
			]
		: [];
	return box("trak", track, handler, ...edits);
};
const movie = (...entries: [number, number][]) => {
	return box("moov", movieHeader, movieTrack(7, "vide", ...entries));
};

function read(...parts: Uint8Array[]) {
	return readMp4Presentation(
		new Blob(parts.map((part) => new Uint8Array(part))),
		new AbortController().signal,
	);
}

const track = (
	id: number,
	first: number,
	end: number,
	type: "video" | "audio" = "video",
) => ({
	id,
	type,
	getFirstTimestamp: async () => first,
	computeDuration: async () => end,
});
function trim(...tracks: ReturnType<typeof track>[]) {
	return trimMovie(movie([2000, 1000]), ...tracks);
}
function trimMovie(data: Uint8Array, ...tracks: ReturnType<typeof track>[]) {
	return getMp4Trim(new Blob([new Uint8Array(data)]), {
		getFormat: async () => ({ mimeType: "video/mp4" }),
		getTracks: async () => tracks,
	});
}

describe("MP4 presentation", () => {
	it.each([
		[-1, 2],
		[-1024 / 48000, 3],
		[-1, 3],
	])(
		"uses the visible interval for packets from %s to %s",
		async (first, last) => {
			expect(await trim(track(7, first, last))).toEqual({ start: 0, end: 2 });
		},
	);
	it("allows AAC priming and a partial last packet", async () => {
		expect(await trim(track(7, -1024 / 48000, 2.01))).toBeUndefined();
	});
	it("ignores multiple timecode edits alongside picture and sound", async () => {
		const clip = box(
			"moov",
			movieHeader,
			movieTrack(7, "vide", [2000, 1000]),
			movieTrack(8, "soun", [2000, 48000]),
			movieTrack(9, "tmcd", [1000, 0], [1000, 48000]),
		);
		expect(await read(clip)).toEqual(
			new Map([
				[7, 2],
				[8, 2],
			]),
		);
	});
	it("keeps the last pictures if sound simply finishes sooner", async () => {
		const clip = box(
			"moov",
			movieHeader,
			movieTrack(7, "vide", [2000, 1000]),
			movieTrack(8, "soun", [1700, 48000]),
		);
		expect(
			await trimMovie(clip, track(7, -1, 2), track(8, -1, 1.7, "audio")),
		).toEqual({ start: 0, end: 2 });
	});
	it("rejects a cut if the sound has extra packets beyond its own earlier end", async () => {
		const clip = box(
			"moov",
			movieHeader,
			movieTrack(7, "vide", [2000, 0]),
			movieTrack(8, "soun", [1700, 0]),
		);
		await expect(
			trimMovie(clip, track(7, 0, 3), track(8, 0, 3, "audio")),
		).rejects.toThrow();
	});
	it("includes the empty edit before a delayed track", async () => {
		expect(await read(movie([250, -1], [1750, 0]))).toEqual(new Map([[7, 2]]));
	});
	it("allows an open-ended edit before many fragments", async () => {
		const fragments = Array.from({ length: 1050 }, () => box("moof"));
		expect(await read(movie([0, 1024]), ...fragments)).toEqual(
			new Map([[7, Infinity]]),
		);
	});
	it("copies a movie with no edit list", async () => {
		expect(await read(movie())).toEqual(new Map());
	});
	it("reads the end without a browser decoder", async () => {
		expect(
			await read(
				box("ftyp", new TextEncoder().encode("hvc1")),
				movie([2000, 1000]),
			),
		).toEqual(new Map([[7, 2]]));
	});
	it("rejects separate parts of a track", async () => {
		await expect(read(movie([1000, 0], [1000, 48000]))).rejects.toThrow();
	});
});
