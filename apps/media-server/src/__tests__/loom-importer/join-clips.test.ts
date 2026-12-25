import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { cp, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "bun";
import {
	type ClipSegment,
	joinClips as joinWithSignal,
} from "../../loom-importer/join-clips";

const joinClips = (lists: ClipSegment[][]) =>
	joinWithSignal(lists, new AbortController().signal);

describe("joinClips", () => {
	let root: string;
	let copies = 0;
	const run = (cmd: string[]) => {
		const result = spawnSync({ cmd, stderr: "pipe" });
		if (result.exitCode !== 0) throw new Error(result.stderr.toString());
		return result.stdout.toString();
	};
	const make = (
		name: string,
		start: number,
		seconds = { v: 2, a: 2 },
		mux = ["-muxdelay", "0", "-muxpreload", "0"],
	) => {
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
				String(seconds[kind]),
				"-c",
				codec,
				...mux,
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
		make("intro", 0, { v: 0.3, a: 0.3 });
		make("long-sound", 0, { v: 2, a: 2.5 }, []);
		make("much-sound", 0, { v: 2, a: 5 });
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

	// The clock reference of the first packet that carries one, in seconds.
	const clock = async (path: string) => {
		const bytes = await readFile(path);
		for (let packet = 0; packet < bytes.length; packet += 188)
			if (
				(bytes[packet + 3] ?? 0) & 0x20 &&
				(bytes[packet + 4] ?? 0) > 6 &&
				(bytes[packet + 5] ?? 0) & 0x10
			)
				return bytes.readUInt32BE(packet + 6) / 45_000;
		throw new Error("The segment has no clock reference");
	};

	test("moves the clock reference with the packets", async () => {
		const lists = await playlists(["zero", "two", "zero"], [0, 0, 1]);
		const path = lists[0]?.[2]?.path ?? "";
		const before = [await clock(path), starts(lists[0])[2] ?? 0];
		expect(await joinClips(lists)).toBe(true);
		const moved = (starts(lists[0])[2] ?? 0) - (before[1] ?? 0);
		expect(moved).toBeGreaterThan(3.9);
		expect((await clock(path)) - (before[0] ?? 0)).toBeCloseTo(moved, 3);
	});

	test("does not trust a wrong length in the playlist", async () => {
		for (const seconds of [0, 7]) {
			const lists = await playlists(["zero", "zero"], [0, 1]);
			for (const one of lists.flat()) one.seconds = seconds;
			expect(await joinClips(lists)).toBe(true);
			for (const segments of lists)
				expect(Math.abs((starts(segments)[1] ?? 0) - 2)).toBeLessThan(0.1);
		}
	});

	test("starts a clip after sound that outlasts its picture", async () => {
		const lists = await playlists(["long-sound", "long-sound"], [0, 1]);
		const end = Number(
			run([
				"ffprobe",
				"-v",
				"error",
				"-show_entries",
				"packet=dts_time",
				"-of",
				"csv=p=0",
				lists[1]?.[0]?.path ?? "",
			])
				.trim()
				.split("\n")
				.at(-1)
				?.replace(",", ""),
		);
		expect(await joinClips(lists)).toBe(true);
		expect(starts(lists[1])[1]).toBeGreaterThan(end - 0.1);
	});

	test("joins a very short intro", async () => {
		const lists = await playlists(["intro", "zero", "zero"], [0, 1, 2]);
		expect(await joinClips(lists)).toBe(true);
		for (const segments of lists) {
			const [, second = 0, third = 0] = starts(segments);
			expect(Math.abs(second - 0.3)).toBeLessThan(0.1);
			expect(Math.abs(third - 2.3)).toBeLessThan(0.15);
		}
	});

	test("writes nothing when track ids change inside a segment", async () => {
		const lists = await playlists(["zero", "zero"], [0, 1]);
		const path = lists[0]?.[1]?.path ?? "";
		const other = join(root, "other-id.ts");
		run([
			"ffmpeg",
			"-v",
			"error",
			"-y",
			"-i",
			path,
			"-c",
			"copy",
			"-mpegts_start_pid",
			"0x101",
			other,
		]);
		await writeFile(
			path,
			Buffer.concat([await readFile(path), await readFile(other)]),
		);
		await untouched(lists);
	});

	test("does not take a still picture for a join", async () => {
		const still = join(root, "still-v.ts");
		run([
			"ffmpeg",
			"-v",
			"error",
			"-f",
			"lavfi",
			"-i",
			"testsrc2=size=160x120:rate=30",
			"-t",
			"6",
			"-vf",
			"select='lt(t,0.34)+gt(t,5.95)'",
			"-fps_mode",
			"passthrough",
			"-c:v",
			"libx264",
			"-muxdelay",
			"0",
			"-muxpreload",
			"0",
			"-f",
			"mpegts",
			still,
		]);
		make("six", 6);
		const goesOn = async (next: string): Promise<ClipSegment[]> => {
			const path = join(root, `still-next-${next}.ts`);
			await cp(join(root, `${next}-v.ts`), path);
			return [
				{ path: still, seconds: 6, clip: 0, missing: false },
				{ path, seconds: 2, clip: 1, missing: false },
			];
		};
		await untouched([await goesOn("six")]);
		const restarts = [await goesOn("zero")];
		expect(await joinClips(restarts)).toBe(true);
		expect(Math.abs((starts(restarts[0])[1] ?? 0) - 6)).toBeLessThan(0.2);
	});

	test("writes nothing when a clip lacks its sound or its picture", async () => {
		for (const list of [0, 1]) {
			const lists = await playlists(["zero", "zero", "zero"], [0, 1, 2]);
			const segments = lists[list] ?? [];
			segments[1] = { ...(segments[1] as ClipSegment), missing: true };
			await untouched(lists);
		}
	});

	test("writes nothing when sound runs far past its picture", async () => {
		await untouched(await playlists(["much-sound", "zero"], [0, 1]));
	});

	test("sees a restart when the first piece of a clip is missing", async () => {
		const lists = await playlists(["intro", "zero", "two"], [0, 1, 1]);
		for (const segments of lists) {
			segments[0] = { ...(segments[0] as ClipSegment), seconds: 0.3 };
			segments[1] = { ...(segments[1] as ClipSegment), missing: true };
		}
		expect(await joinClips(lists)).toBe(true);
		expect(Math.abs((starts(lists[0])[2] ?? 0) - 2.3)).toBeLessThan(0.15);
	});

	test("writes nothing for a length that is no number or a cancelled import", async () => {
		const lists = await playlists(["zero", "zero"], [0, 1]);
		for (const one of lists.flat()) one.seconds = Number.POSITIVE_INFINITY;
		await untouched(lists);
		const cancelled = await playlists(["zero", "zero"], [0, 1]);
		const before = await readFile(cancelled[0]?.[1]?.path ?? "");
		await expect(
			joinWithSignal(cancelled, AbortSignal.abort(new Error("stop"))),
		).rejects.toThrow("stop");
		expect(await readFile(cancelled[0]?.[1]?.path ?? "")).toEqual(before);
	});

	test("holds the last picture of a slow clip as long as the playlist says", async () => {
		const slow = join(root, "slow-v.ts");
		run([
			"ffmpeg",
			"-v",
			"error",
			"-f",
			"lavfi",
			"-i",
			"testsrc2=size=160x120:rate=1",
			"-t",
			"2",
			"-c:v",
			"libx264",
			"-bf",
			"0",
			"-muxdelay",
			"0",
			"-muxpreload",
			"0",
			"-f",
			"mpegts",
			slow,
		]);
		const [[next] = []] = await playlists(["zero"], [1]);
		const segments = [
			{ path: slow, seconds: 2, clip: 0, missing: false },
			next as ClipSegment,
		];
		expect(await joinClips([segments])).toBe(true);
		expect(Math.abs((starts(segments)[1] ?? 0) - 2)).toBeLessThan(0.1);
	});

	test("joins clips when only the last one has much more sound", async () => {
		const lists = await playlists(["zero", "much-sound"], [0, 1]);
		expect(await joinClips(lists)).toBe(true);
		expect(Math.abs((starts(lists[0])[1] ?? 0) - 2)).toBeLessThan(0.1);
	});

	test("adds no pause where reordered pictures already follow on", async () => {
		const segments = await Promise.all(
			[0, 1].map(async (clip): Promise<ClipSegment> => {
				const path = join(root, `reordered-${clip}-v.ts`);
				run([
					"ffmpeg",
					"-v",
					"error",
					"-f",
					"lavfi",
					"-i",
					"testsrc2=size=160x120:rate=10",
					"-t",
					"2",
					"-c:v",
					"libx264",
					"-bf",
					"2",
					"-muxdelay",
					"0",
					"-muxpreload",
					"0",
					"-f",
					"mpegts",
					path,
				]);
				return { path, seconds: 2, clip, missing: false };
			}),
		);
		const before = starts(segments);
		expect(await joinClips([segments])).toBe(true);
		expect((starts(segments)[1] ?? 0) - (before[1] ?? 0)).toBeCloseTo(2, 2);
	});

	test("keeps the last picture of a slow clip that has a piece of its own", async () => {
		const pieces = await Promise.all(
			[
				[0, 6],
				[6, 1],
			].map(async ([start = 0, seconds = 0]): Promise<ClipSegment> => {
				const path = join(root, `one-frame-${start}-v.ts`);
				run([
					"ffmpeg",
					"-v",
					"error",
					"-f",
					"lavfi",
					"-i",
					"testsrc2=size=160x120:rate=1",
					"-t",
					String(seconds),
					"-c:v",
					"libx264",
					"-bf",
					"0",
					"-muxdelay",
					"0",
					"-muxpreload",
					"0",
					"-output_ts_offset",
					String(start),
					"-f",
					"mpegts",
					path,
				]);
				return { path, seconds, clip: 0, missing: false };
			}),
		);
		const [[next] = []] = await playlists(["zero"], [1]);
		const segments = [...pieces, next as ClipSegment];
		expect(await joinClips([segments])).toBe(true);
		expect(Math.abs((starts(segments)[2] ?? 0) - 7)).toBeLessThan(0.1);
	});
});
