import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "bun";
import {
	LoomLengthMismatchError,
	readClockSeconds,
	readSegmentSpan,
} from "../../loom-importer/segment-length";

const signal = new AbortController().signal;
const SOUND = ["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"];
const PICTURE = ["-f", "lavfi", "-i", "testsrc2=size=160x120:rate=30"];

describe("segment lengths", () => {
	let root: string;
	const make = (name: string, args: string[]) => {
		const path = join(root, `${name}.ts`);
		const result = spawnSync({
			cmd: [
				"ffmpeg",
				"-v",
				"error",
				...args,
				"-c:v",
				"libx264",
				"-preset",
				"ultrafast",
				"-c:a",
				"aac",
				"-f",
				"mpegts",
				path,
			],
			stderr: "pipe",
		});
		if (result.exitCode !== 0) throw new Error(result.stderr.toString());
		return path;
	};

	beforeAll(async () => {
		root = await mkdtemp(join(tmpdir(), "segment-length-"));
	});

	afterAll(async () => {
		await rm(root, { recursive: true, force: true });
	});

	test("reads how much a segment holds", async () => {
		for (const [name, args, seconds] of [
			["sound", [...SOUND, "-t", "6"], 6],
			["picture", [...PICTURE, "-t", "6"], 6],
			["both", [...PICTURE, ...SOUND, "-t", "6"], 6],
			["wrap", [...SOUND, "-t", "6", "-output_ts_offset", "95440"], 6],
			[
				"one-packet",
				[
					...SOUND,
					"-t",
					"3",
					"-b:a",
					"64k",
					"-pes_payload_size",
					"60000",
					"-muxdelay",
					"12",
				],
				3,
			],
		] as const) {
			const held = (await readSegmentSpan(make(name, [...args]), signal))
				?.seconds;
			expect(Math.abs((held ?? 0) - seconds)).toBeLessThan(0.1);
		}
	});

	test("counts the longest track of a segment", async () => {
		const path = make("uneven", ["-t", "2", ...PICTURE, "-t", "9", ...SOUND]);
		expect((await readSegmentSpan(path, signal))?.seconds).toBeGreaterThan(8.9);
	});

	test("does not judge a file that is not a transport stream", async () => {
		const path = join(root, "other.ts");
		await writeFile(path, "something else");
		expect(await readSegmentSpan(path, signal)).toBeNull();
		expect(
			await readClockSeconds(
				[{ path, seconds: 1, clip: 0, missing: false }],
				signal,
			),
		).toBeNull();
	});

	test("accepts segments of about the listed length and refuses longer ones", async () => {
		const path = make("six", [...SOUND, "-t", "6"]);
		const clock = (seconds: number, missing = false) =>
			readClockSeconds([{ path, seconds, clip: 0, missing }], signal);
		for (const seconds of [20, 6, 5.2])
			expect(Math.abs(((await clock(seconds)) ?? 0) - 6)).toBeLessThan(0.1);
		expect(await clock(0)).toBeNull();
		expect(await clock(1, true)).toBe(0);
		await expect(clock(4.5)).rejects.toThrow(LoomLengthMismatchError);
	});

	const listedSegments = (
		name: string,
		rows: number[][],
		missing = -1,
		source = SOUND,
	) =>
		rows.map(([offset, held, seconds], index) => ({
			path: make(`${name}-${index}`, [
				...source,
				"-t",
				String(held),
				"-output_ts_offset",
				String(offset),
			]),
			seconds: seconds ?? 0,
			clip: 0,
			missing: index === missing,
		}));

	test("accepts neighbouring segments whose listed lengths are swapped", async () => {
		const segments = listedSegments("swapped", [
			[0, 5, 5],
			[5, 5, 0.1],
			[10, 0.1, 5],
		]);
		const seconds = (await readClockSeconds(segments, signal)) ?? 0;
		expect(Math.abs(seconds - 10.1)).toBeLessThan(0.1);
		const empty = join(root, "swapped-empty.ts");
		await writeFile(empty, "");
		expect(
			await readClockSeconds(
				[
					...segments.slice(0, 2),
					{ path: empty, seconds: 5, clip: 0, missing: false },
				],
				signal,
			),
		).toBeNull();
	});

	test("accepts swapped lengths after a missing segment or a clock jump", async () => {
		const afterHole = listedSegments(
			"hole",
			[
				[0, 2, 2],
				[2, 2, 2],
				[4, 2, 2],
				[6, 5, 0.1],
				[11, 0.1, 5],
			],
			1,
		);
		expect(await readClockSeconds(afterHole, signal)).not.toBeNull();
		const afterJump = listedSegments("jump", [
			[0, 2, 2],
			[300, 2, 2],
			[302, 5, 0.1],
			[307, 0.1, 5],
		]);
		expect(await readClockSeconds(afterJump, signal)).not.toBeNull();
		const lostTail = listedSegments(
			"lost-tail",
			[
				[0, 5, 5],
				[5, 5, 0.1],
				[10, 0.1, 5],
			],
			2,
		);
		expect(await readClockSeconds(lostTail, signal)).not.toBeNull();
		const twoHoles = listedSegments("two-holes", [
			[0, 1, 1],
			[1, 0.75, 0.75],
			[1.75, 1, 1],
			[2.75, 0.75, 0.75],
			[3.5, 5, 0.1],
			[8.5, 0.1, 5],
		]).map((segment, index) => ({
			...segment,
			missing: index === 1 || index === 3,
		}));
		expect(await readClockSeconds(twoHoles, signal)).not.toBeNull();
		const overlapsAfterHoles = listedSegments("overlap-holes", [
			[0, 2, 2],
			[2, 1, 0.1],
			[1.25, 2, 1.25],
			[3.25, 1, 0.1],
			[2.5, 2, 1.25],
			[4.5, 5, 0.1],
			[9.5, 0.1, 5],
		]).map((segment, index) => ({
			...segment,
			missing: index === 1 || index === 3,
		}));
		expect(await readClockSeconds(overlapsAfterHoles, signal)).not.toBeNull();
	});

	test("refuses a long segment that a lost one would hide", async () => {
		for (const [name, rows, missing] of [
			[
				"hidden-middle",
				[
					[0, 5, 5],
					[5, 1, 3],
					[5, 5, 5],
					[10, 4, 1],
				],
				1,
			],
			[
				"hidden-tail",
				[
					[0, 5, 5],
					[5, 4, 1],
					[9, 5, 5],
					[14, 1, 3],
				],
				3,
			],
		] as const)
			await expect(
				readClockSeconds(
					listedSegments(
						name,
						rows.map((row) => [...row]),
						missing,
					),
					signal,
				),
			).rejects.toThrow(LoomLengthMismatchError);
	});

	test("refuses a long segment behind a lost one at a low frame rate", async () => {
		const segments = listedSegments(
			"slow",
			[
				[0, 5, 5],
				[5, 1, 0.1],
				[5, 3, 1.25],
			],
			1,
			["-f", "lavfi", "-i", "testsrc2=size=160x120:rate=2"],
		);
		await expect(readClockSeconds(segments, signal)).rejects.toThrow(
			LoomLengthMismatchError,
		);
	});

	test("refuses a long segment after many ordinary ones", async () => {
		const segments = listedSegments(
			"many",
			[
				...Array.from({ length: 40 }, (_, index) => [index, 1, 1]),
				[40, 2.5, 1],
			],
			-1,
			PICTURE,
		);
		await expect(readClockSeconds(segments, signal)).rejects.toThrow(
			LoomLengthMismatchError,
		);
	});

	test("refuses segments that go back over the ones before them", async () => {
		for (const [name, rows] of [
			[
				"back",
				[
					[0, 6, 6],
					[0, 6, 1],
				],
			],
			[
				"back-after-long",
				[
					[0, 5, 5],
					[5, 5, 0.1],
					[5, 0.1, 5],
				],
			],
		] as const)
			await expect(
				readClockSeconds(
					listedSegments(
						name,
						rows.map((row) => [...row]),
					),
					signal,
				),
			).rejects.toThrow(LoomLengthMismatchError);
	});

	test("goes by the clock when segments overlap", async () => {
		const segments = Array.from({ length: 20 }, (_, index) => ({
			path: make(`overlap-${index}`, [
				...SOUND,
				"-t",
				"2.4",
				"-output_ts_offset",
				String(index * 2),
			]),
			seconds: 2,
			clip: 0,
			missing: false,
		}));
		const seconds = (await readClockSeconds(segments, signal)) ?? 0;
		expect(Math.abs(seconds - 40.4)).toBeLessThan(0.1);
	});

	test("counts every clip on its own clock", async () => {
		const segments = [0, 1].map((clip) => ({
			path: make(`clip-${clip}`, [
				...SOUND,
				"-t",
				"3",
				"-output_ts_offset",
				String(clip * 500),
			]),
			seconds: 3,
			clip,
			missing: false,
		}));
		const seconds = (await readClockSeconds(segments, signal)) ?? 0;
		expect(Math.abs(seconds - 6)).toBeLessThan(0.1);
	});
});
