import type { InputTrack } from "mediabunny";
import { describe, expect, it, vi } from "vitest";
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

const trackMedia = (kind: string) =>
	box(
		"mdia",
		box("mdhd", words(0, 0, 0, 48000)),
		box("hdlr", words(0, 0), new TextEncoder().encode(kind)),
	);

const movieTrack = (
	id: number,
	kind: string,
	...entries: [number, number][]
) => {
	const track = box("tkhd", words(0, 0, 0, id));
	const handler = trackMedia(kind);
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

vi.mock("mediabunny", () => ({
	EncodedPacketSink: class {
		constructor(private track: { first: number; end: number; frame: number }) {}
		async getFirstPacket() {
			return { timestamp: this.track.first, duration: this.track.frame };
		}
		async getPacket() {
			return {
				timestamp: this.track.end - this.track.frame,
				duration: this.track.frame,
			};
		}
	},
}));

const track = (
	id: number,
	first: number,
	end: number,
	type: "video" | "audio" = "video",
	frame = 1 / 30,
) => ({ id, type, first, end, frame }) as unknown as InputTrack;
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
		const clip = box(
			"moov",
			movieHeader,
			movieTrack(7, "vide", [2000, 1000]),
			movieTrack(8, "soun", [2000, 1024]),
		);
		expect(
			await trimMovie(
				clip,
				track(7, 0, 2),
				track(8, -1024 / 48000, 2.01, "audio"),
			),
		).toBeUndefined();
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
	it("trims both tracks when QuickTime keeps one extra reference picture", async () => {
		const clip = box(
			"moov",
			movieHeader,
			movieTrack(7, "vide", [2500, 1024]),
			movieTrack(8, "soun", [2500, 1024]),
		);
		expect(
			await trimMovie(
				clip,
				track(7, 0, 76 / 30),
				track(8, -1024 / 48000, 2.517333333, "audio"),
			),
		).toEqual({ start: 0, end: 2.5 });
	});

	it("copies a long last picture whose start is still visible", async () => {
		expect(await trim(track(7, 0, 2.067, "video", 0.1))).toBeUndefined();
	});

	it("ignores a zero-length picture at the written end", async () => {
		expect(await trim(track(7, 0, 2, "video", 0))).toBeUndefined();
	});

	it("omits the last reference picture when the written end rounds up", async () => {
		const clip = movie([2501, 0]);
		expect(await trimMovie(clip, track(7, 0, 76 / 30))).toEqual({
			start: 0,
			end: 2.5,
		});
	});

	it("ignores rounding within half a frame on an ordinary clip", async () => {
		expect(await trim(track(7, -0.01, 2.01))).toBeUndefined();
	});

	it("recognizes a single leading frame and a single trailing frame at 120 fps", async () => {
		for (const [first, end] of [
			[-1 / 120, 2],
			[0, 2 + 1 / 120],
		] as const) {
			expect(await trim(track(7, first, end, "video", 1 / 120))).toEqual({
				start: 0,
				end: 2,
			});
		}
	});

	it("uses the earlier cut when sound ends just before the picture", async () => {
		const clip = box(
			"moov",
			movieHeader,
			movieTrack(7, "vide", [2000, 0]),
			movieTrack(8, "soun", [1950, 0]),
		);
		expect(
			await trimMovie(clip, track(7, 0, 2), track(8, 0, 3, "audio")),
		).toEqual({ start: 0, end: 1.95 });
	});

	it("rejects a delayed track whose earlier samples would fill the gap", async () => {
		await expect(read(movie([250, -1], [1750, 48000]))).rejects.toThrow(
			"visible part",
		);
	});

	it("rejects an open-ended edit with a later media start", async () => {
		await expect(read(movie([0, 4801]))).rejects.toThrow("visible part");
		expect(await read(movie([0, 4800]))).toEqual(new Map([[7, Infinity]]));
	});

	it("allows an edit list with no entries", async () => {
		const clip = box(
			"moov",
			movieHeader,
			box(
				"trak",
				box("tkhd", words(0, 0, 0, 7)),
				trackMedia("vide"),
				box("edts", box("elst", words(0, 0))),
			),
		);
		expect(await read(clip)).toEqual(new Map());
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
