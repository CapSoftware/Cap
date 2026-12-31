import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { holdsHiddenMedia } from "../../lib/hidden-media";
import { exceedsRequestedLength } from "../../lib/media-common";
import { probeVideo, probeVideoFile } from "../../lib/media-probe";
import {
	copyFileToMp4,
	planSpeculativeProcess,
	processVideo,
} from "../../lib/media-video";
import type { TempFileHandle } from "../../lib/temp-files";
import {
	endWithoutLength,
	ffmpeg,
	readFilm,
	TRIMMED,
	trimFilm,
	VISIBLE,
	writeFilm,
} from "./trimmed-source";

const directory = mkdtempSync(join(tmpdir(), "cap-trimmed-"));
const at = (name: string) => join(directory, name);
const plain = at("plain.mp4");
const cuts = ["start", "end", "middle", "tail"];
const outputs: TempFileHandle[] = [];

beforeAll(() => {
	writeFilm(plain, [{ seconds: 4, kind: VISIBLE }]);
	writeFilm(at("whole-start.mp4"), [
		{ seconds: 1, kind: TRIMMED },
		{ seconds: 4, kind: VISIBLE },
	]);
	trimFilm(at("whole-start.mp4"), at("start.mp4"), [[1, 5]]);
	writeFilm(at("whole-end.mp4"), [
		{ seconds: 4, kind: VISIBLE },
		{ seconds: 1, kind: TRIMMED },
	]);
	trimFilm(at("whole-end.mp4"), at("end.mp4"), [[0, 4]]);
	writeFilm(at("whole-tail.mp4"), [
		{ seconds: 4, kind: VISIBLE },
		{ seconds: 2 / 30, kind: TRIMMED },
	]);
	trimFilm(at("whole-tail.mp4"), at("tail.mp4"), [[0, 4]]);
	writeFilm(at("whole-middle.mp4"), [
		{ seconds: 2, kind: VISIBLE },
		{ seconds: 1, kind: TRIMMED },
		{ seconds: 2, kind: VISIBLE },
	]);
	trimFilm(at("whole-middle.mp4"), at("middle.mp4"), [
		[0, 2],
		[3, 5],
	]);
});

afterAll(async () => {
	await Promise.all(outputs.map((output) => output.cleanup()));
	rmSync(directory, { recursive: true, force: true });
});

async function expectOnlyTheVisiblePart(output: TempFileHandle) {
	outputs.push(output);
	expect((await probeVideoFile(output.path)).duration).toBeCloseTo(4, 0);
	for (const everySample of [false, true]) {
		const film = readFilm(output.path, everySample);
		expect(film.trimmedPictures).toBe(0);
		expect(film.trimmedSound).toBe(0);
		expect(film.pictures).toBeWithin(118, 123);
		expect(film.soundSeconds).toBeWithin(3.9, 4.1);
	}
}

describe("a trimmed source", () => {
	test.each(cuts)("is recognised when the %s is cut", async (cut) => {
		expect(await holdsHiddenMedia(at(`${cut}.mp4`))).toBe(true);
	});

	test.each(cuts)("is as long as its visible part, cut %s", async (cut) => {
		const metadata = await probeVideoFile(at(`${cut}.mp4`));
		expect(metadata.duration).toBeWithin(3.9, 4.1);
		expect(exceedsRequestedLength(metadata, 4.2)).toBe(false);
		expect(exceedsRequestedLength(metadata, 3.8)).toBe(true);
	});

	test.each(["start", "end", "tail"])(
		"has the same length at an address, cut %s",
		async (cut) => {
			const path = at(`${cut}.mp4`);
			const server = Bun.serve({
				port: 0,
				fetch: () => new Response(Bun.file(path)),
			});
			try {
				const remote = await probeVideo(
					`http://127.0.0.1:${server.port}/film.mp4`,
				);
				expect(remote.duration).toBe((await probeVideoFile(path)).duration);
			} finally {
				await server.stop(true);
			}
		},
	);

	test.each(cuts)("is written without the cut %s", async (cut) => {
		const source = at(`${cut}.mp4`);
		const metadata = await probeVideoFile(source);
		await expectOnlyTheVisiblePart(await processVideo(source, metadata));
	});

	test.each(cuts)(
		"is written without the cut %s when only a remux was asked for",
		async (cut) => {
			await expectOnlyTheVisiblePart(await copyFileToMp4(at(`${cut}.mp4`)));
		},
	);

	test("is written without the cut end when only the level would change", async () => {
		const source = at("end.mp4");
		const output = await processVideo(source, await probeVideoFile(source), {
			normalizeH264Level: true,
		});
		await expectOnlyTheVisiblePart(output);
	});

	test("does not take an encode that was planned before the cut was seen", async () => {
		const plan = async (path: string) =>
			await planSpeculativeProcess(
				path,
				await probeVideoFile(path),
				{ maxWidth: 160, maxHeight: 90 },
				at("planned.mp4"),
			);
		const early = await plan(at("whole-end.mp4"));
		const complete = await plan(at("end.mp4"));
		expect(early?.key).toBeString();
		expect(complete?.key).toBeString();
		expect(complete?.key).not.toBe(early?.key);
	});

	test("is encoded on the GPU from frames the CPU decoded", async () => {
		const settings = {
			CAP_MEDIA_VIDEO_ENCODER: "nvenc",
			CAP_NVENC_GPU_DECODE_CODECS: "h264",
		};
		const previous = Object.keys(settings).map(
			(name) => [name, process.env[name]] as const,
		);
		Object.assign(process.env, settings);
		try {
			const plan = async (path: string, options = {}) =>
				(
					await planSpeculativeProcess(
						path,
						await probeVideoFile(path),
						options,
						at("planned.mp4"),
					)
				)?.args.join(" ");
			const smaller = { maxWidth: 160, maxHeight: 90 };
			expect(await plan(plain, smaller)).toContain("cuvid");
			expect(await plan(plain)).toBeUndefined();
			for (const options of [smaller, {}]) {
				const args = await plan(at("end.mp4"), options);
				expect(args).toContain("-c:v h264_nvenc");
				expect(args).toContain("-c:a aac");
				expect(args).not.toContain("cuvid");
			}
		} finally {
			for (const [name, value] of previous) {
				if (value === undefined) delete process.env[name];
				else process.env[name] = value;
			}
		}
	});
});

describe("the length of a trimmed source", () => {
	test("reaches to the cut inside a long still picture", async () => {
		ffmpeg([
			"-f",
			"lavfi",
			"-i",
			"color=c=blue:s=160x90:r=1:d=3",
			"-vf",
			"setpts=N*4/TB",
			"-fps_mode",
			"passthrough",
			"-c:v",
			"libx264",
			"-y",
			at("whole-still.mp4"),
		]);
		trimFilm(at("whole-still.mp4"), at("still.mp4"), [[0, 6]]);
		expect(await holdsHiddenMedia(at("still.mp4"))).toBe(true);
		const { duration } = await probeVideoFile(at("still.mp4"));
		expect(duration).toBeCloseTo(6, 1);
	});
});

describe("a source that is not trimmed", () => {
	test("is copied as it is", async () => {
		const output = await processVideo(plain, await probeVideoFile(plain));
		outputs.push(output);
		const packets = (path: string) =>
			ffmpeg(["-i", path, "-c", "copy", "-f", "streamhash", "-"]).toString();
		expect(packets(output.path)).toBe(packets(plain));
	});

	const kinds: Record<string, { args: string[]; inputArgs?: string[] }> = {
		"quicktime.mov": { args: ["-c", "copy"] },
		"fragmented.mp4": {
			args: ["-c", "copy", "-movflags", "frag_keyframe+empty_moov"],
		},
		"no-edit-list.mp4": { args: ["-c", "copy", "-use_editlist", "0"] },
		"later-start.mp4": {
			args: ["-c", "copy"],
			inputArgs: ["-itsoffset", "0.7"],
		},
		"later-sound.mp4": {
			args: ["-map", "0:v", "-map", "1:a", "-c", "copy"],
			inputArgs: ["-i", plain, "-itsoffset", "0.5"],
		},
		"b-frames.mp4": { args: ["-c:a", "copy", "-c:v", "libx264", "-bf", "8"] },
		"silent.mp4": { args: ["-c", "copy", "-an"] },
		"many-tracks.mp4": {
			args: ["-map", "0:v", ...Array(6).fill(["-map", "0:a"]).flat()],
		},
		"web.webm": { args: ["-c:v", "libvpx", "-c:a", "libopus"] },
	};
	test.each(Object.keys(kinds))("is not mistaken for one: %s", async (name) => {
		const { args = [], inputArgs = [] } = kinds[name] ?? {};
		ffmpeg([...inputArgs, "-i", plain, ...args, "-y", at(name)]);
		expect(await holdsHiddenMedia(at(name))).toBe(false);
	});

	test("is not mistaken for one when its last picture has no length", async () => {
		const whole = at("whole-no-b-frames.mp4");
		ffmpeg([
			...["-i", plain, "-c:a", "copy", "-c:v", "libx264", "-bf", "0"],
			...["-y", whole],
		]);
		endWithoutLength(whole, at("no-length.mp4"));
		expect(await holdsHiddenMedia(at("no-length.mp4"))).toBe(false);
		trimFilm(whole, at("one-picture-less.mp4"), [[0, 3.95]]);
		expect(await holdsHiddenMedia(at("one-picture-less.mp4"))).toBe(true);
	});

	test("may hide two packets of sound at a low sample rate", async () => {
		const whole = at("whole-16khz.mp4");
		ffmpeg(["-i", plain, "-vn", "-ar", "16000", "-c:a", "aac", "-y", whole]);
		trimFilm(whole, at("two-packets.mp4"), [[0.07, 4]]);
		expect(await holdsHiddenMedia(at("two-packets.mp4"))).toBe(false);
		trimFilm(whole, at("three-packets.mp4"), [[0.14, 4]]);
		expect(await holdsHiddenMedia(at("three-packets.mp4"))).toBe(true);
	});

	test("keeps its length when it starts late", async () => {
		const late = at("late.mp4");
		ffmpeg(["-itsoffset", "0.7", "-i", plain, "-c", "copy", "-y", late]);
		expect((await probeVideoFile(late)).duration).toBeCloseTo(4.7, 1);
	});

	test("is what a file counts as when it cannot be read in time", async () => {
		expect(await holdsHiddenMedia(at("end.mp4"), undefined, 0)).toBe(false);
	});

	test("is not what a file counts as when it cannot be opened", async () => {
		writeFileSync(at("broken.mp4"), "not a film");
		expect(await holdsHiddenMedia(at("broken.mp4"))).toBe(true);
	});
});
