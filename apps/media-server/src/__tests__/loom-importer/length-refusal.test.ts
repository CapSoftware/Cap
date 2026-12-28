import { expect, test } from "bun:test";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
	lengthRefusalLine,
	PartLengths,
} from "../../loom-importer/length-refusal";
import {
	readClockSeconds,
	type SegmentSpan,
} from "../../loom-importer/segment-length";

const parts = () => new PartLengths([[{ clip: 0, missing: false }]]);
const picture = (seconds: number): SegmentSpan => ({
	first: 0,
	last: seconds * 90000,
	seconds,
	picture: seconds,
	sound: null,
});
function sound(first: number, seconds: number): SegmentSpan {
	return {
		...picture(seconds),
		picture: null,
		sound: { first, end: first + seconds * 90000, seconds },
	};
}
const event = "loom_import_length_refused";
function recording(
	lengths: PartLengths,
	clockSeconds: number | null = 16,
	picture: number | null = 16,
	sound: number | null = 14,
) {
	return JSON.parse(
		lengthRefusalLine({
			rule: "recording",
			reported: 12,
			ends: { picture, sound, last: Math.max(picture ?? 0, sound ?? 0) },
			playlists: { lengths, listedSeconds: 13, clockSeconds },
		}),
	);
}

test("only the named categories leave a refusal", () => {
	const privatePart = {
		clip: 0,
		missing: false,
		path: "https://private.invalid/path?signed=1",
		title: "PRIVATE",
		id: "sensitive",
	};
	const lengths = new PartLengths([[privatePart, { clip: 1, missing: true }]]);
	lengths.part(picture(10.5123), 5, true, 0, false);
	const reason = {
		rule: "clip" as const,
		lengths,
		seconds: 5.5123,
		...privatePart,
	};
	expect(JSON.parse(lengthRefusalLine(reason))).toEqual({
		event,
		rule: "clip",
		scan: "through_refusal",
		playlist: "picture",
		unreadable: "none",
		onlyLast: "unknown",
		longParts: "one",
		where: "last_two",
		missing: "yes",
		severalClips: "yes",
		longer: "picture",
		smallParts: "none",
		smallExcess: "under_1",
		excess: "3_to_10",
	});
});

test("backwards steps use the same bands as clip and recording excess", () => {
	for (const [seconds, band] of [
		[1.5, "up_to_1_5"],
		[2, "1_5_to_2"],
		[3, "2_to_3"],
		[10, "3_to_10"],
		[60, "10_to_60"],
		[60.1, "over_60"],
		[Number.NaN, "unknown"],
	] as const) {
		const row = JSON.parse(
			lengthRefusalLine({ rule: "backwards", lengths: parts(), seconds }),
		);
		expect([row.rule, row.excess]).toEqual(["backwards", band]);
	}
});

test("long parts are counted by position and track", () => {
	const lengths = parts();
	lengths.part(sound(0, 7), 4, false, 0, false);
	expect(lengths.summary()).toMatchObject({
		longer: "sound",
		where: "elsewhere",
		longParts: "one",
	});
	for (const count of [2, 3, 4]) {
		lengths.part(picture(9), 6, true, 0, true);
		expect(lengths.summary()).toMatchObject({
			longer: "both",
			where: "both",
			longParts: count === 4 ? "four_or_more" : "two_to_three",
		});
	}
});

test("small overruns count both endpoints and exclude large or negligible differences", () => {
	const lengths = parts();
	for (const [extra, amount, band] of [
		[0.19, "none", "under_1"],
		[1.01, "none", "under_1"],
		[0.2, "one", "under_1"],
		[0.8, "two_to_five", "1_to_2"],
		[1, "two_to_five", "1_to_2"],
		[0.5, "two_to_five", "2_to_3"],
		[0.5, "two_to_five", "2_to_3"],
		[0.5, "more", "more"],
	] as const) {
		lengths.part(picture(5 + extra), 5, false, 0, true);
		expect(lengths.summary()).toMatchObject({
			smallParts: amount,
			smallExcess: band,
		});
	}
});

test("checks both finished tracks against each limit without printing either length", () => {
	const lengths = parts();
	lengths.part(picture(16), 16, false, 0, false);
	lengths.finishPlaylist(16);
	expect(recording(lengths)).toEqual({
		event,
		rule: "recording",
		scan: "all",
		playlist: "picture",
		unreadable: "none",
		onlyLast: "unknown",
		longParts: "none",
		where: "unknown",
		missing: "no",
		severalClips: "no",
		longer: "picture",
		smallParts: "none",
		smallExcess: "under_1",
		overLoom: "3_to_10",
		overList: "2_to_3",
		checkedExcess: "2_to_3",
		soundOverlap: "unknown",
		clockFitsBoth: "no",
		gaps: "none",
		fitsWithoutGaps: "no",
	});
	expect(recording(lengths, 16, 14, 16).longer).toBe("sound");
	expect(recording(lengths, 16, 16, 16).longer).toBe("both");
	expect(recording(lengths, null)).toMatchObject({
		gaps: "unknown",
		fitsWithoutGaps: "unknown",
		clockFitsBoth: "unknown",
	});
	expect(recording(lengths, 14).clockFitsBoth).toBe("yes");
});

test("a direct file has no list or segment clock", () => {
	const row = JSON.parse(
		lengthRefusalLine({
			rule: "recording",
			ends: { picture: 9, sound: 16, last: 16 },
			reported: 10,
			playlists: null,
		}),
	);
	expect(row).toMatchObject({
		longer: "sound",
		overLoom: "3_to_10",
		overList: "unknown",
		clockFitsBoth: "unknown",
		longParts: "unknown",
		gaps: "unknown",
		missing: "unknown",
		severalClips: "unknown",
		soundOverlap: "unknown",
		fitsWithoutGaps: "unknown",
	});
});

test("sound runs into the next piece only inside one clip", () => {
	for (const [delta, sameClip, want] of [
		[-900, true, "yes"],
		[0, true, "no"],
		[500, true, "no"],
		[-900, false, "unknown"],
	] as const) {
		const lengths = parts();
		lengths.part(sound(0, 3), 3, false, 0, false);
		lengths.part(sound(270000 + delta, 3), 3, true, 0, sameClip);
		expect(recording(lengths).soundOverlap).toBe(want);
	}
});

test("only positive gaps contribute and each playlist must fit on its own", () => {
	for (const [gap, want] of [
		[-1, "none"],
		[0, "none"],
		[1, "up_to_1"],
		[2, "1_to_2"],
		[3, "2_to_3"],
		[10, "3_to_10"],
		[11, "over_10"],
	] as const) {
		const lengths = parts();
		lengths.part(picture(2), 2, false, gap / 2, true);
		lengths.part(picture(2), 2, false, gap / 2, true);
		lengths.finishPlaylist(16);
		expect(recording(lengths)).toMatchObject({
			gaps: want,
			fitsWithoutGaps: gap >= 2 ? "yes" : "no",
		});
	}
});

test("two pictures a second leave frame steps in the picture playlist alone", () => {
	const list = Array.from({ length: 6 }, () => ({ clip: 0, missing: false }));
	const lengths = new PartLengths([list, list]);
	for (let i = 0; i < 6; i++)
		lengths.part(picture(2), 2, false, i ? 0.5 : 0, i > 0);
	lengths.finishPlaylist(14.5);
	for (let i = 0; i < 6; i++)
		lengths.part(sound(i * 225000, 2.48), 2, false, i ? 0.02 : 0, i > 0);
	lengths.finishPlaylist(14.98);
	const result = recording(lengths, 14.98);
	expect(result).toMatchObject({
		pictureGaps: "2_to_3",
		pictureFitsWithoutGaps: "yes",
		soundGaps: "none",
		soundFitsWithoutGaps: "no",
	});
	expect(result).not.toHaveProperty("gaps");
	expect(result).not.toHaveProperty("fitsWithoutGaps");
});

test("one combined playlist has just one clock", () => {
	const lengths = parts();
	lengths.part({ ...picture(5), sound: sound(0, 5).sound }, 5, false, 3, true);
	lengths.finishPlaylist(16);
	const result = recording(lengths, 16);
	expect(result).toMatchObject({
		playlist: "both",
		gaps: "2_to_3",
		fitsWithoutGaps: "yes",
	});
	expect(result).not.toHaveProperty("pictureGaps");
	expect(result).not.toHaveProperty("soundGaps");
});

test("subtracts listed missing time and ignores jumps between clips", async () => {
	const signal = new AbortController().signal;
	const dir = await mkdtemp(join(tmpdir(), "loom-gap-"));
	try {
		const piece = (at: number) => {
			const file = join(dir, `${at}.ts`);
			const result = Bun.spawnSync([
				"ffmpeg",
				"-v",
				"error",
				"-f",
				"lavfi",
				"-i",
				"testsrc2=size=64x64:rate=10",
				"-t",
				"1",
				"-c:v",
				"libx264",
				"-preset",
				"ultrafast",
				"-output_ts_offset",
				String(at),
				"-f",
				"mpegts",
				file,
			]);
			expect(result.exitCode).toBe(0);
			return { path: file, seconds: 1, clip: 0, missing: false };
		};
		const list = [
			piece(0),
			{ path: "absent", seconds: 2, clip: 0, missing: true },
			piece(5),
			{ ...piece(98), clip: 1 },
		];
		const lengths = new PartLengths([list]);
		const clock = await readClockSeconds(list, signal, lengths);
		expect(clock).toBeCloseTo(6.8);
		expect(recording(lengths, clock)).toMatchObject({
			missing: "yes",
			severalClips: "yes",
			gaps: "2_to_3",
		});
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
});

test("a failed measurement is unknown and an exception cannot supply log text", () => {
	const lengths = parts();
	lengths.unreadablePart(false);
	expect(recording(lengths, null)).toMatchObject({
		longParts: "unknown",
		smallParts: "unknown",
		where: "unknown",
		soundOverlap: "unknown",
	});
	const line = lengthRefusalLine({
		rule: "recording",
		get ends(): never {
			throw new Error("PRIVATE");
		},
		reported: 120.123,
		playlists: null,
	});
	expect(JSON.parse(line)).toEqual({
		event,
		rule: "recording",
		details: "unknown",
	});
});

function longRecording(jump: number) {
	const lengths = parts();
	for (let index = 0; index < 300; index++) {
		const gap = index === 0 ? 0 : index === 150 ? jump : 1 / 30;
		lengths.part(picture(5 - 1 / 30), 5, false, gap, index > 0);
	}
	const clock = 1500 - 2 / 30 + jump;
	lengths.finishPlaylist(clock);
	return JSON.parse(
		lengthRefusalLine({
			rule: "recording",
			reported: 1500,
			ends: { picture: 1503, sound: null, last: 1503 },
			playlists: { lengths, listedSeconds: 1500, clockSeconds: clock },
		}),
	);
}

test("a long playlist of ordinary frame steps has no jumps", () => {
	expect(longRecording(1 / 30).gaps).toBe("none");
});

test("a single three-second jump counts in full among ordinary frame steps", () => {
	expect(longRecording(3)).toMatchObject({
		gaps: "2_to_3",
		clockFitsBoth: "no",
		fitsWithoutGaps: "yes",
	});
});

test("an empty last sound part leaves the complete picture playlist comparable", async () => {
	const dir = await mkdtemp(join(tmpdir(), "loom-tail-"));
	const signal = new AbortController().signal;
	try {
		const make = (source: string, name: string) => {
			const path = join(dir, name);
			const result = Bun.spawnSync([
				"ffmpeg",
				"-v",
				"error",
				"-f",
				"lavfi",
				"-i",
				source,
				"-t",
				"2",
				"-c:v",
				"libx264",
				"-c:a",
				"aac",
				"-f",
				"mpegts",
				path,
			]);
			expect(result.exitCode).toBe(0);
			return { path, seconds: 1.6, clip: 0, missing: false };
		};
		const first = make("testsrc2=size=64x64:rate=20", "picture.ts");
		const video = [first];
		const empty = join(dir, "empty.ts");
		const audio = [
			make("sine=frequency=440:sample_rate=48000", "sound.ts"),
			{ ...first, path: empty },
		];
		await writeFile(empty, new Uint8Array());
		const lengths = new PartLengths([video, audio]);
		expect(await readClockSeconds(video, signal, lengths)).toBeCloseTo(1.95);
		expect(await readClockSeconds(audio, signal, lengths)).toBeNull();
		expect(recording(lengths, null)).toMatchObject({
			playlist: "picture",
			unreadable: "one",
			onlyLast: "yes",
			longParts: "none",
			smallParts: "one",
			smallExcess: "under_1",
			pictureGaps: "none",
			soundGaps: "unknown",
			pictureFitsWithoutGaps: "yes",
			soundFitsWithoutGaps: "unknown",
			clockFitsBoth: "unknown",
		});
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
});

test("an unreadable picture playlist cannot erase the sound measurements", () => {
	const lengths = parts();
	lengths.unreadablePart(false);
	lengths.finishPlaylist(null);
	lengths.part(sound(0, 7), 5, true, 0, false);
	lengths.finishPlaylist(7);
	expect(recording(lengths, null)).toMatchObject({
		playlist: "sound",
		unreadable: "one",
		onlyLast: "no",
		longParts: "one",
		where: "last_two",
	});
	lengths.unreadablePart(true);
	lengths.finishPlaylist(null);
	expect(recording(lengths, null)).toMatchObject({
		playlist: "sound",
		unreadable: "more",
		onlyLast: "no",
	});
});

test("no complete playlist leaves no measured totals", () => {
	const lengths = parts();
	lengths.unreadablePart(true);
	lengths.unreadablePart(false);
	lengths.finishPlaylist(null);
	expect(recording(lengths, null)).toMatchObject({
		playlist: "unknown",
		unreadable: "more",
		onlyLast: "no",
		longParts: "unknown",
		smallExcess: "unknown",
		gaps: "unknown",
	});
});

test("parallel picture and sound lists do not count the same overrun twice", () => {
	const lengths = parts();
	for (const list of [picture(5.3), sound(0, 5.3)]) {
		for (let i = 0; i < 4; i++) lengths.part(list, 5, false, 0, true);
		lengths.finishPlaylist(21.2);
	}
	expect(recording(lengths)).toMatchObject({
		playlist: "both",
		unreadable: "none",
		onlyLast: "unknown",
		smallParts: "two_to_five",
		smallExcess: "1_to_2",
	});
});

test("the count and the total each take the larger list, in either order", () => {
	for (const order of [true, false]) {
		const lengths = parts();
		for (const video of [order, !order]) {
			for (let i = 0; i < (video ? 1 : 6); i++)
				lengths.part(video ? picture(6) : sound(0, 5.4), 5, false, 0, true);
			lengths.finishPlaylist(16);
		}
		expect(recording(lengths)).toMatchObject({
			smallParts: "more",
			smallExcess: "2_to_3",
			playlist: "sound",
		});
	}
});

test("a playlist with picture and sound is labelled both", () => {
	const lengths = parts();
	lengths.part(
		{ ...picture(5.4), sound: sound(0, 5.4).sound },
		5,
		false,
		0,
		false,
	);
	lengths.finishPlaylist(5.4);
	expect(recording(lengths).playlist).toBe("both");
});

test("keeps the finished end separate from the excess that triggered the rule", () => {
	const lengths = parts();
	for (const [clockSeconds, checkedExcess] of [
		[103, "2_to_3"],
		[null, "over_60"],
		[180, "over_60"],
	] as const) {
		const line = lengthRefusalLine({
			rule: "recording",
			ends: { picture: 165, sound: null, last: 165 },
			reported: 99,
			playlists: { lengths, listedSeconds: 100, clockSeconds },
		});
		expect(JSON.parse(line)).toMatchObject({
			overLoom: "over_60",
			overList: "over_60",
			checkedExcess,
		});
	}
});

test("a sum on the three-second boundary stays in its band", () => {
	const lengths = parts();
	for (const gap of [0.21, 1.86, 0.93])
		lengths.part(picture(5), 5, false, gap, true);
	lengths.finishPlaylist(18);
	expect(recording(lengths, 18).gaps).toBe("2_to_3");
});

test("a listed missing part separates the sound packets on either side", () => {
	const lengths = parts();
	lengths.part(sound(0, 3), 3, false, 0, false);
	lengths.missingPart();
	lengths.part(sound(200000, 3), 3, true, 0, true);
	expect(recording(lengths).soundOverlap).toBe("unknown");
});

test("a step back reports only what was seen through the refusal", () => {
	const piece = { clip: 0, missing: false };
	const lengths = new PartLengths([[piece, piece], [piece]]);
	lengths.part(picture(7), 5, false, 0, false);
	lengths.part(picture(5), 5, true, -2, true);
	const line = () =>
		JSON.parse(lengthRefusalLine({ rule: "backwards", lengths, seconds: 2 }));
	expect(line()).toMatchObject({ scan: "through_refusal", longParts: "one" });
	lengths.finishPlaylist(10);
	lengths.part(sound(0, 5), 5, true, 0, false);
	expect(line().scan).toBe("all");
});

test("a refusal keeps the sound playlist with an unreadable last part", () => {
	const piece = { clip: 0, missing: false };
	for (const rule of ["clip", "backwards"] as const) {
		const lengths = new PartLengths([[piece], [piece, piece, piece]]);
		lengths.part(picture(5), 5, true, 0, false);
		lengths.finishPlaylist(5);
		lengths.part(sound(0, 7), 5, false, 0, false);
		lengths.part(sound(630000, 5.5), 5, true, 0, true);
		lengths.unreadablePart(true);
		expect(
			JSON.parse(lengthRefusalLine({ rule, lengths, seconds: 2 })),
		).toMatchObject({
			playlist: "sound",
			unreadable: "one",
			onlyLast: "yes",
			longParts: "one",
			where: "elsewhere",
			longer: "sound",
			smallParts: "one",
		});
	}
});

test("the separate sound clock takes precedence over sound in the picture playlist", () => {
	const piece = { clip: 0, missing: false };
	const list = [piece, piece];
	const lengths = new PartLengths([list, list]);
	const combined = { ...picture(6), sound: sound(0, 6).sound };
	lengths.part(combined, 6, true, 0, false);
	lengths.part(combined, 6, true, 3, true);
	lengths.finishPlaylist(15);
	lengths.part(sound(0, 8), 6, true, 0, false);
	lengths.part(sound(720000, 8), 6, true, 0, true);
	lengths.finishPlaylist(16);
	expect(recording(lengths, 16)).toMatchObject({
		pictureGaps: "2_to_3",
		pictureFitsWithoutGaps: "yes",
		soundGaps: "none",
		soundFitsWithoutGaps: "no",
	});
});
