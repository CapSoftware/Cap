import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "bun";
import {
	assertListedLengths,
	LoomLengthMismatchError,
	readHeldSeconds,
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
			const held = await readHeldSeconds(make(name, [...args]), signal);
			expect(Math.abs((held ?? 0) - seconds)).toBeLessThan(0.1);
		}
	});

	test("counts the longest track of a segment", async () => {
		const path = make("uneven", ["-t", "2", ...PICTURE, "-t", "9", ...SOUND]);
		expect(await readHeldSeconds(path, signal)).toBeGreaterThan(8.9);
	});

	test("does not judge a file that is not a transport stream", async () => {
		const path = join(root, "other.ts");
		await writeFile(path, "something else");
		expect(await readHeldSeconds(path, signal)).toBeNull();
		await assertListedLengths([{ path, seconds: 1, missing: false }], signal);
	});

	test("accepts segments of about the listed length and refuses longer ones", async () => {
		const path = make("six", [...SOUND, "-t", "6"]);
		for (const seconds of [20, 6, 5.2, 0])
			await assertListedLengths([{ path, seconds, missing: false }], signal);
		await assertListedLengths([{ path, seconds: 1, missing: true }], signal);
		const long = [
			{ path, seconds: 6, missing: false },
			{ path, seconds: 4.5, missing: false },
		];
		await expect(assertListedLengths(long, signal)).rejects.toThrow(
			LoomLengthMismatchError,
		);
	});
});
