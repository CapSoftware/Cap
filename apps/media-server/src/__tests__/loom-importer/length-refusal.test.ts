import { expect, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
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
	lengths.finishPlaylist(16);
	expect(recording(lengths)).toEqual({
		event,
		rule: "recording",
		longParts: "none",
		where: "unknown",
		missing: "no",
		severalClips: "no",
		longer: "picture",
		smallParts: "none",
		smallExcess: "under_1",
		overLoom: "3_to_10",
		overList: "2_to_3",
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
		for (const clock of [16, 15]) {
			lengths.part(picture(2), 2, false, gap / 2, true);
			lengths.part(picture(2), 2, false, gap / 2, true);
			lengths.finishPlaylist(clock);
		}
		expect(recording(lengths)).toMatchObject({
			gaps: want,
			fitsWithoutGaps: gap >= 2 ? "yes" : "no",
		});
	}
	const lengths = parts();
	lengths.part(picture(2), 2, true, 5, true);
	lengths.finishPlaylist(16);
	lengths.finishPlaylist(15);
	expect(recording(lengths).fitsWithoutGaps).toBe("no");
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
	lengths.part(null, 0, false, 0, false);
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
