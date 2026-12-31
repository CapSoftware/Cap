import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "bun";
import {
	keepTrackIds,
	readSegment,
} from "../../loom-importer/transport-stream";

describe("keepTrackIds", () => {
	let root: string;
	const segment = async (name: string, args: string[]) => {
		const path = join(root, name);
		const result = spawnSync({
			cmd: [
				"ffmpeg",
				"-v",
				"error",
				"-f",
				"lavfi",
				"-i",
				"testsrc2=size=160x120:rate=30",
				"-f",
				"lavfi",
				"-i",
				"sine=frequency=440:sample_rate=48000",
				"-t",
				"1",
				...args,
				"-f",
				"mpegts",
				path,
			],
			stderr: "pipe",
		});
		if (result.exitCode !== 0) throw new Error(result.stderr.toString());
		return path;
	};
	const both = ["-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac"];
	const pids = async (path: string) => [
		...(readSegment(await readFile(path))?.tracks.values() ?? []),
	];
	const moved = (name: string, pid = "0x101") =>
		segment(name, [...both, "-mpegts_start_pid", pid]);
	const unchanged = async (paths: string[]) => {
		const last = paths.at(-1) ?? "";
		const before = await readFile(last);
		expect(await keepTrackIds(paths)).toBe(0);
		expect((await readFile(last)).equals(before)).toBe(true);
	};

	beforeAll(async () => {
		root = await mkdtemp(join(tmpdir(), "loom-track-ids-"));
	});
	afterAll(async () => {
		if (root) await rm(root, { recursive: true, force: true });
	});

	test("never writes segments that keep their ids", async () => {
		const paths = [
			await segment("same-0.ts", both),
			await segment("same-1.ts", both),
		];
		const before = await Promise.all(paths.map((path) => readFile(path)));
		expect(await keepTrackIds(paths)).toBe(0);
		expect(await Promise.all(paths.map((path) => readFile(path)))).toEqual(
			before,
		);
	});

	test("restores every byte of a segment whose ids changed", async () => {
		const first = await segment("ids-0.ts", both);
		const same = await segment("ids-1.ts", both);
		const other = await moved("ids-2.ts");
		expect(await pids(first)).toEqual([0x100, 0x101]);
		expect(await pids(other)).toEqual([0x101, 0x102]);
		expect(await keepTrackIds([first, other])).toBe(1);
		expect((await readFile(other)).equals(await readFile(same))).toBe(true);
	});

	test("still renames the whole packets of a segment that ends torn", async () => {
		const first = await segment("torn-0.ts", both);
		const torn = await moved("torn-1.ts");
		const whole = await readFile(first);
		await writeFile(torn, (await readFile(torn)).subarray(0, -100));
		expect(await keepTrackIds([first, torn])).toBe(1);
		const renamed = await readFile(torn);
		const packets = whole.length - 188;
		expect(renamed.length).toBe(whole.length - 100);
		expect(
			renamed.subarray(0, packets).equals(whole.subarray(0, packets)),
		).toBe(true);
	});

	test("leaves segments with other tracks or another format alone", async () => {
		const first = await segment("other-0.ts", both);
		const audio = await segment("other-1.ts", ["-vn", "-c:a", "aac"]);
		const text = join(root, "other-2.ts");
		await writeFile(text, "not a transport stream");
		const before = await readFile(audio);
		expect(await keepTrackIds([first, audio, text])).toBe(0);
		expect((await readFile(audio)).equals(before)).toBe(true);
		expect(await keepTrackIds([text, first])).toBe(0);
	});

	test("leaves a segment alone when the wanted id is already in use", async () => {
		const first = await segment("used-0.ts", both);
		const other = await moved("used-1.ts");
		const bytes = await readFile(other);
		const extra = Buffer.alloc(188, 0xff);
		extra.set([0x47, 0x01, 0x00, 0x10]);
		await writeFile(other, Buffer.concat([bytes, extra]));
		await unchanged([first, other]);
	});

	test("leaves a segment alone when its ids change inside it", async () => {
		const first = await segment("inside-0.ts", both);
		const other = await moved("inside-1.ts", "0x201");
		await writeFile(
			other,
			Buffer.concat([await readFile(other), await readFile(first)]),
		);
		await unchanged([first, other]);
	});

	test("leaves a segment with two tracks of one type alone", async () => {
		const twice = [...both, "-map", "0:v", "-map", "1:a", "-map", "1:a"];
		await unchanged([
			await segment("twice-0.ts", twice),
			await segment("twice-1.ts", [...twice, "-mpegts_start_pid", "0x101"]),
		]);
	});
});
