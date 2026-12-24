import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { cp, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "bun";
import { type ClipSegment, joinClips } from "../../loom-importer/join-clips";

describe("joinClips", () => {
	let root: string;
	let copies = 0;
	const run = (cmd: string[]) => {
		const result = spawnSync({ cmd, stderr: "pipe" });
		if (result.exitCode !== 0) throw new Error(result.stderr.toString());
		return result.stdout.toString();
	};
	const make = (name: string, start: number) => {
		for (const [kind, source, codec] of [
			["v", "testsrc2=size=160x120:rate=30", "libx264"],
			["a", "sine=frequency=440:sample_rate=48000", "aac"],
		] as const)
			run([
				"ffmpeg",
				"-v",
				"error",
				"-f",
				"lavfi",
				"-i",
				source,
				"-t",
				"2",
				"-c",
				codec,
				"-muxdelay",
				"0",
				"-muxpreload",
				"0",
				"-output_ts_offset",
				String(start),
				"-f",
				"mpegts",
				join(root, `${name}-${kind}.ts`),
			]);
	};
	const playlists = async (names: string[], clips: number[]) => {
		const copy = ++copies;
		return Promise.all(
			["v", "a"].map((kind) =>
				Promise.all(
					names.map(async (name, index): Promise<ClipSegment> => {
						const path = join(root, `copy${copy}-${index}-${kind}.ts`);
						await cp(join(root, `${name}-${kind}.ts`), path);
						return {
							path,
							seconds: 2,
							clip: clips[index] ?? 0,
							missing: false,
						};
					}),
				),
			),
		);
	};
	const starts = (segments: ClipSegment[] = []) =>
		segments.map(({ path }) =>
			Number(
				run([
					"ffprobe",
					"-v",
					"error",
					"-show_entries",
					"format=start_time",
					"-of",
					"csv=p=0",
					path,
				]),
			),
		);
	const untouched = async (lists: ClipSegment[][]) => {
		const read = () =>
			Promise.all(lists.flat().map(({ path }) => readFile(path)));
		const before = await read();
		expect(await joinClips(lists)).toBe(false);
		expect(await read()).toEqual(before);
	};

	beforeAll(async () => {
		root = await mkdtemp(join(tmpdir(), "loom-join-clips-"));
		make("zero", 0);
		make("two", 2);
		make("wrapping", 95_443);
	});
	afterAll(async () => {
		if (root) await rm(root, { recursive: true, force: true });
	});

	test("moves every clip that starts the clock again", async () => {
		const lists = await playlists(
			["zero", "two", "zero", "zero"],
			[0, 0, 1, 2],
		);
		expect(await joinClips(lists)).toBe(true);
		for (const segments of lists)
			for (const [index, start] of starts(segments).entries())
				expect(Math.abs(start - index * 2)).toBeLessThan(0.1);
	});

	test("keeps sound and picture in step when a clip starts late", async () => {
		const lists = await playlists(["two", "zero", "two"], [0, 1, 1]);
		const before = lists.map((segments) => starts(segments));
		expect(await joinClips(lists)).toBe(true);
		const moved = lists.map((segments, list) =>
			starts(segments).map(
				(start, index) => start - (before[list]?.[index] ?? 0),
			),
		);
		expect(moved[0]?.[0]).toBe(0);
		expect(Math.abs((moved[0]?.[1] ?? 0) - 4)).toBeLessThan(0.1);
		expect(moved[0]?.[2]).toBeCloseTo(moved[0]?.[1] ?? 0, 4);
		expect(moved[1]).toEqual(
			(moved[0] ?? []).map((ticks) => expect.closeTo(ticks, 4)),
		);
	});

	test("reads a clock that starts over inside a clip", async () => {
		const lists = await playlists(["wrapping", "zero"], [0, 1]);
		expect(await joinClips(lists)).toBe(true);
		const end = 95_445 - 2 ** 33 / 90_000;
		for (const segments of lists)
			expect(Math.abs((starts(segments)[1] ?? 0) - end)).toBeLessThan(0.1);
	});

	test("writes nothing without a restart, or when the playlists disagree", async () => {
		await untouched(await playlists(["zero", "two"], [0, 0]));
		await untouched(await playlists(["zero", "two"], [0, 1]));
		const [video = [], audio = []] = await playlists(["zero", "zero"], [0, 1]);
		await untouched([video, audio.map((one) => ({ ...one, clip: 0 }))]);
		const [, going = []] = await playlists(["zero", "two"], [0, 1]);
		await untouched([video, going]);
	});

	test("leaves room for a missing piece", async () => {
		const lists = await playlists(["zero", "two", "zero"], [0, 0, 1]);
		for (const segments of lists)
			segments[1] = { ...(segments[1] as ClipSegment), missing: true };
		expect(await joinClips(lists)).toBe(true);
		expect(Math.abs((starts(lists[0])[2] ?? 0) - 4)).toBeLessThan(0.1);
	});
});
