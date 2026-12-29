import type { InputTrack } from "mediabunny";
import { describe, expect, it, vi } from "vitest";
import { getMp4Trim, readMp4Presentation } from "@/lib/mp4-presentation";
import { box, mdat } from "../fixtures/fmp4";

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
		constructor(
			private track: { first: number | null; end: number; frame: number },
		) {}
		async getFirstPacket() {
			if (this.track.first === null) return null;
			return { timestamp: this.track.first, duration: this.track.frame };
		}
		async getPacket() {
			if (this.track.first === null) return null;
			return {
				timestamp: this.track.end - this.track.frame,
				duration: this.track.frame,
			};
		}
	},
}));

const track = (
	id: number,
	first: number | null,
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
	it("allows HE-AAC priming but trims a longer hidden start", async () => {
		const clip = box(
			"moov",
			movieHeader,
			movieTrack(7, "vide", [2000, 0]),
			movieTrack(8, "soun", [2000, 5058]),
		);
		const sound = (start: number) => track(8, start, 2, "audio", 2048 / 44100);
		expect(
			await trimMovie(clip, track(7, 0, 2), sound(-5058 / 44100)),
		).toBeUndefined();
		expect(await trimMovie(clip, track(7, 0, 2), sound(-0.3))).toEqual({
			start: 0,
			end: 2,
		});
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
				[7, { begin: 0, end: 2 }],
				[8, { begin: 0, end: 2 }],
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

	it.each([2.067, 9])(
		"trims earlier hidden pictures when the last packet at %s has no duration",
		async (timestamp) => {
			expect(await trim(track(7, 0, timestamp, "video", 0))).toEqual({
				start: 0,
				end: 2,
			});
		},
	);

	it.each([1.99999, 2, 2.00001])(
		"passes the visible end for a packet at %s",
		async (time) => {
			const ends = new Map<number, number>();
			const video = track(7, 0, time, "video", 0);
			await getMp4Trim(
				new Blob([new Uint8Array(movie([2000, 0]))]),
				{
					getFormat: async () => ({ mimeType: "video/mp4" }),
					getTracks: async () => [video],
				},
				undefined,
				ends,
			);
			expect(ends.get(7)).toBe(2);
		},
	);

	it.each([2, 2.0016])(
		"ignores an empty last picture at %s within movie clock rounding",
		async (timestamp) => {
			expect(await trim(track(7, 0, timestamp, "video", 0))).toBeUndefined();
		},
	);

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

	it.each([10, 15])(
		"copies a delayed %i fps track with decoder lead-in",
		async (fps) => {
			const clip = movie([250, -1], [1750, 96000 / fps]);
			expect(
				await trimMovie(clip, track(7, 0.25, 2, "video", 1 / fps)),
			).toBeUndefined();
		},
	);

	it("rejects earlier pictures that could fill a leading gap", async () => {
		const clip = movie([250, -1], [1750, 48000]);
		await expect(trimMovie(clip, track(7, 0, 2))).rejects.toThrow(
			"visible part",
		);
	});

	it.each([10, 15, 30])(
		"allows a %i fps open edit with two pictures of decoder delay",
		async (fps) => {
			const first = 2 / fps;
			expect(
				await trimMovie(
					movie([0, 96000 / fps]),
					track(7, first, 2, "video", 1 / fps),
				),
			).toBeUndefined();
		},
	);

	it("rejects real earlier packets in an open edit", async () => {
		await expect(trimMovie(movie([0, 24000]), track(7, 0, 2))).rejects.toThrow(
			"visible part",
		);
	});

	it("uses media time for an open edit even after an empty edit", async () => {
		const clip = movie([250, -1], [0, 4800]);
		expect(await trimMovie(clip, track(7, 0.1, 2))).toBeUndefined();
		await expect(trimMovie(clip, track(7, 0, 2))).rejects.toThrow();
	});

	it("keeps a short final picture that finishes at the visible end", async () => {
		expect(await trim(track(7, 0, 2, "video", 0.0005))).toBeUndefined();
	});

	it("skips an empty audio track beside an edited picture", async () => {
		const clip = box(
			"moov",
			movieHeader,
			movieTrack(7, "vide", [2000, 48000]),
			movieTrack(8, "soun", [2000, 0]),
		);
		expect(
			await trimMovie(clip, track(7, -1, 2), track(8, null, 0, "audio")),
		).toEqual({ start: 0, end: 2 });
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
		expect(await read(movie([250, -1], [1750, 0]))).toEqual(
			new Map([[7, { begin: 0.25, end: 2 }]]),
		);
	});
	it("allows an open-ended edit before many fragments", async () => {
		const fragments = Array.from({ length: 1050 }, () => box("moof"));
		expect(await read(movie([0, 1024]), ...fragments)).toEqual(
			new Map([[7, { begin: 1024 / 48000, end: Infinity }]]),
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
		).toEqual(new Map([[7, { begin: 0, end: 2 }]]));
	});
	it("rejects separate parts of a track", async () => {
		await expect(read(movie([1000, 0], [1000, 48000]))).rejects.toThrow();
	});
});

it("batches adjacent top-level headers and skips large payloads", async () => {
	class CountedBlob extends Blob {
		reads: [number, number][] = [];
		override slice(start = 0, end = this.size, type?: string) {
			this.reads.push([start, end]);
			return super.slice(start, end, type);
		}
	}
	const prefix = Array.from(
		{ length: 200 },
		() => new Uint8Array(box("free", words(0))),
	);
	const payload = new Uint8Array(box("mdat", new Uint8Array(500000)));
	const moov = new Uint8Array(movie([1000, 0]));
	const file = new CountedBlob([...prefix, payload, moov]);
	expect(await readMp4Presentation(file)).toEqual(await read(moov));
	expect(file.reads.map(([start]) => start)).toEqual([
		0,
		file.size - moov.length,
	]);
	expect(file.reads.every(([a, b]) => b - a <= 4096)).toBe(true);
});

it("reads a movie inside the first window at a nonzero offset", async () => {
	const moov = movie([1000, 0]);
	expect(await read(box("ftyp", words(0)), moov)).toEqual(await read(moov));
});

it("checks cancellation after the header read even when the movie is in the window", async () => {
	const controller = new AbortController();
	const reading = readMp4Presentation(
		new Blob([new Uint8Array(movie([1000, 0]))]),
		controller.signal,
	);
	controller.abort();
	await expect(reading).rejects.toMatchObject({ name: "AbortError" });
});

it("refills a split extended header and reads a movie larger than the window", async () => {
	const prefix = box("free", new Uint8Array(4096 - 8 - 12));
	const moov = box(
		"moov",
		movieHeader,
		box("free", new Uint8Array(5000)),
		movieTrack(7, "vide", [1000, 0]),
	);
	expect(await read(prefix, mdat(128, { large: true }), moov)).toEqual(
		await read(movie([1000, 0])),
	);
});
