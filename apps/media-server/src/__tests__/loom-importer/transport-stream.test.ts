import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "bun";
import { keepTrackIds, readTracks } from "../../loom-importer/transport-stream";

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
	const pids = async (path: string) =>
		readTracks(await readFile(path))?.tracks.map((track) => track.pid);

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
		const moved = await segment("ids-2.ts", [
			...both,
			"-mpegts_start_pid",
			"0x101",
		]);
		expect(await pids(first)).toEqual([0x100, 0x101]);
		expect(await pids(moved)).toEqual([0x101, 0x102]);
		expect(await keepTrackIds([first, moved])).toBe(1);
		expect((await readFile(moved)).equals(await readFile(same))).toBe(true);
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
});
