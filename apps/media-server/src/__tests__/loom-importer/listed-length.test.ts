import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { cp, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "bun";
import { type ClipSegment, joinClips } from "../../loom-importer/join-clips";
import { keepListedLength } from "../../loom-importer/listed-length";

const signal = new AbortController().signal;

describe("keepListedLength", () => {
	let root: string;
	let copies = 0;
	const run = (cmd: string[]) => {
		const result = spawnSync({ cmd, stderr: "pipe" });
		if (result.exitCode !== 0) throw new Error(result.stderr.toString());
		return result.stdout.toString();
	};
	const make = (kind: "v" | "a" | "av", start: number, seconds: number) =>
		run([
			"ffmpeg",
			"-v",
			"error",
			"-y",
			...(kind.includes("v")
				? ["-f", "lavfi", "-i", "testsrc2=size=160x120:rate=30"]
				: []),
			...(kind.includes("a")
				? ["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"]
				: []),
			"-t",
			String(seconds),
			"-muxdelay",
			"0",
			"-muxpreload",
			"0",
			"-output_ts_offset",
			String(start),
			"-f",
			"mpegts",
			join(root, `${kind}-${start}-${seconds}.ts`),
		]);
	const segments = (kind: "v" | "a" | "av", parts: [number, number][]) =>
		Promise.all(
			parts.map(async ([start, seconds]): Promise<ClipSegment> => {
				const path = join(root, `copy-${++copies}.ts`);
				await cp(join(root, `${kind}-${start}-${seconds}.ts`), path);
				return { path, seconds: 2, clip: 0, missing: false };
			}),
		);
	const times = (path: string, stream: "v" | "a") =>
		run([
			"ffprobe",
			"-v",
			"error",
			"-select_streams",
			`${stream}:0`,
			"-show_entries",
			"packet=pts_time",
			"-of",
			"csv=p=0",
			path,
		])
			.trim()
			.split("\n")
			.map(Number.parseFloat)
			.filter(Number.isFinite)
			.sort((a, b) => a - b);

	beforeAll(async () => {
		root = await mkdtemp(join(tmpdir(), "listed-length-"));
		for (const [start, seconds] of [
			[1, 2],
			[1, 2.3],
			[3, 2],
			[3, 9],
			[1, 9],
			[10, 2],
			[10, 9],
			[19, 2],
			[1, 4],
		] as const)
			make("a", start, seconds);
		make("v", 1, 2);
		make("v", 3, 2);
		make("v", 3, 9);
		make("av", 1, 9);
	});

	afterAll(async () => {
		await rm(root, { recursive: true, force: true });
	});

	test("does not write segments of the listed length", async () => {
		for (const [kind, parts] of [
			["a", [[1, 2.3] as [number, number], [3, 2] as [number, number]]],
			["v", [[1, 2] as [number, number], [3, 2] as [number, number]]],
		] as const) {
			const list = await segments(kind, [...parts]);
			const before = await Promise.all(list.map(({ path }) => readFile(path)));
			expect(await keepListedLength(list, signal)).toMatchObject({
				shortened: 0,
				checked: true,
			});
			const now = await Promise.all(list.map(({ path }) => readFile(path)));
			expect(now.every((bytes, index) => before[index]?.equals(bytes))).toBe(
				true,
			);
		}
	});

	test("keeps the last segment to its listed length", async () => {
		for (const kind of ["a", "v"] as const) {
			const list = await segments(kind, [
				[1, 2],
				[3, 9],
			]);
			const whole = times(list[1]?.path ?? "", kind);
			expect((await keepListedLength(list, signal)).shortened).toBe(1);
			const kept = times(list[1]?.path ?? "", kind);
			expect(kept).toEqual(whole.slice(0, kept.length));
			expect(kept.at(-1)).toBeGreaterThan(4.8);
			expect(kept.at(-1)).toBeLessThan(5.2);
		}
	});

	test("keeps segments in the middle to their listed length, in step", async () => {
		const list = await segments("a", [
			[1, 9],
			[10, 9],
			[19, 2],
		]);
		expect((await keepListedLength(list, signal)).shortened).toBe(2);
		const [first = [], second = [], third = []] = list.map(({ path }) =>
			times(path, "a"),
		);
		expect(first[0]).toBeCloseTo(1, 1);
		expect(first.at(-1)).toBeLessThan(3.2);
		expect(Math.abs((second[0] ?? 0) - 3)).toBeLessThan(0.05);
		expect(second.at(-1)).toBeLessThan(5.2);
		expect(Math.abs((third[0] ?? 0) - 5)).toBeLessThan(0.05);
		expect(third.at(-1)).toBeLessThan(7.2);
	});

	test("does not guess where a segment after a missing one belongs", async () => {
		const list = await segments("a", [
			[1, 9],
			[10, 9],
			[19, 2],
		]);
		if (list[1]) list[1].missing = true;
		expect(keepListedLength(list, signal)).rejects.toThrow(
			"kept to its length",
		);
	});

	test("does not close a gap that was there before", async () => {
		const list = await segments("a", [
			[1, 4],
			[10, 2],
		]);
		expect((await keepListedLength(list, signal)).shortened).toBe(1);
		expect(times(list[0]?.path ?? "", "a").at(-1)).toBeLessThan(3.2);
		expect(times(list[1]?.path ?? "", "a")[0]).toBeCloseTo(10, 1);
	});

	test("sees sound that sits in a single packet", async () => {
		const path = join(root, "one-packet.ts");
		run([
			"ffmpeg",
			"-v",
			"error",
			"-y",
			"-i",
			join(root, "a-1-4.ts"),
			"-c",
			"copy",
			"-muxdelay",
			"12",
			"-pes_payload_size",
			"60000",
			"-f",
			"mpegts",
			path,
		]);
		const whole = times(path, "a");
		const list = [{ path, seconds: 0.06, clip: 0, missing: false }];
		expect((await keepListedLength(list, signal)).shortened).toBe(1);
		const kept = times(path, "a");
		expect(kept).toEqual(whole.slice(0, kept.length));
		expect((kept.at(-1) ?? 0) - (kept[0] ?? 0)).toBeLessThan(0.1);
	});

	test("sees a picture that starts far before the end of the file", async () => {
		const path = join(root, "late-picture.ts");
		run([
			"ffmpeg",
			"-v",
			"error",
			"-y",
			"-f",
			"lavfi",
			"-i",
			"testsrc2=size=1920x1080:rate=10,noise=alls=100:allf=t,select='lt(t,2)+gte(t,5)'",
			"-frames:v",
			"21",
			"-fps_mode",
			"vfr",
			"-c:v",
			"libx264",
			"-preset",
			"ultrafast",
			"-g",
			"1",
			"-qp",
			"1",
			"-f",
			"mpegts",
			path,
		]);
		const list = [{ path, seconds: 2, clip: 0, missing: false }];
		expect((await keepListedLength(list, signal)).shortened).toBe(1);
		expect(times(path, "v")).toHaveLength(20);
	});

	test("leaves segments with more than one track to the check of the file", async () => {
		const list = await segments("av", [[1, 9]]);
		const before = await readFile(list[0]?.path ?? "");
		expect(await keepListedLength(list, signal)).toMatchObject({
			shortened: 0,
			checked: false,
		});
		expect((await readFile(list[0]?.path ?? "")).equals(before)).toBe(true);
	});

	test("joins clips after a long segment was kept to its length", async () => {
		const pictures = await segments("v", [
			[1, 2],
			[1, 2],
		]);
		const sounds = await segments("a", [
			[1, 9],
			[1, 9],
		]);
		for (const list of [pictures, sounds]) if (list[1]) list[1].clip = 1;
		expect((await keepListedLength(pictures, signal)).shortened).toBe(0);
		expect((await keepListedLength(sounds, signal)).shortened).toBe(2);
		expect(await joinClips([pictures, sounds], signal)).toBe(true);
		expect(
			Math.abs((times(pictures[1]?.path ?? "", "v")[0] ?? 0) - 3),
		).toBeLessThan(0.2);
		expect(times(sounds[1]?.path ?? "", "a").at(-1)).toBeLessThan(5.4);
	});

	test("leaves a segment without a listed length as it is", async () => {
		const list = await segments("a", [[1, 2]]);
		const before = await readFile(list[0]?.path ?? "");
		if (list[0]) list[0].seconds = 0;
		expect(await keepListedLength(list, signal)).toMatchObject({
			shortened: 0,
			checked: false,
		});
		expect((await readFile(list[0]?.path ?? "")).equals(before)).toBe(true);
	});

	test("says when a segment cannot be compared with its length", async () => {
		const list = await segments("a", [[1, 2]]);
		await Bun.write(list[0]?.path ?? "", "not a transport stream");
		expect(await keepListedLength(list, signal)).toMatchObject({
			shortened: 0,
			checked: false,
		});
	});
});
