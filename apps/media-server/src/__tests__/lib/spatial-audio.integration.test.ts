import { afterAll, describe, expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { holdsHiddenMedia } from "../../lib/hidden-media";
import { encodeHlsLadder } from "../../lib/hls-ladder-encode";
import {
	extractAudio,
	extractAudioStream,
	inspectAudioTracks,
} from "../../lib/media-audio";
import { probeVideoFile } from "../../lib/media-probe";
import { processVideo } from "../../lib/media-video";
import { trimFilm } from "./trimmed-source";

type Track = { codec: "aac" | "apac"; isDefault: boolean };

const aac = (isDefault: boolean): Track => ({ codec: "aac", isDefault });
const apac = (isDefault: boolean): Track => ({ codec: "apac", isDefault });

const directory = mkdtempSync(join(tmpdir(), "cap-spatial-audio-"));
afterAll(() => rmSync(directory, { recursive: true, force: true }));

// FFmpeg cannot write APAC, so a four-channel PCM track is given its tag, which
// leaves FFmpeg and the parser with a track neither of them can decode.
function writeMov(name: string, tracks: Track[]): string {
	const path = join(directory, `${name}.mov`);
	execFileSync("ffmpeg", [
		"-v",
		"error",
		"-f",
		"lavfi",
		"-i",
		"testsrc2=size=160x90:rate=10:duration=1",
		"-f",
		"lavfi",
		"-i",
		"sine=frequency=440:sample_rate=48000:duration=1,aformat=channel_layouts=stereo",
		"-f",
		"lavfi",
		"-i",
		"sine=frequency=1000:sample_rate=48000:duration=1,aformat=channel_layouts=4.0",
		"-map",
		"0:v",
		...tracks.flatMap(({ codec }) => ["-map", codec === "aac" ? "1:a" : "2:a"]),
		"-c:v",
		"libx264",
		"-preset",
		"ultrafast",
		"-pix_fmt",
		"yuv420p",
		...tracks.flatMap(({ codec, isDefault }, index) => [
			`-c:a:${index}`,
			codec === "aac" ? "aac" : "pcm_s16le",
			`-disposition:a:${index}`,
			isDefault ? "default" : "0",
		]),
		"-y",
		path,
	]);
	const bytes = readFileSync(path);
	for (
		let at = bytes.indexOf("sowt");
		at !== -1;
		at = bytes.indexOf("sowt", at)
	) {
		bytes.write("apac", at, "latin1");
	}
	writeFileSync(path, bytes);
	return path;
}

function audioTracks(path: string): string[] {
	return execFileSync(
		"ffprobe",
		[
			"-v",
			"error",
			"-select_streams",
			"a",
			"-show_entries",
			"stream=codec_name,channels",
			"-of",
			"csv=p=0",
			path,
		],
		{ encoding: "utf8" },
	)
		.trim()
		.split("\n");
}

const layouts: [string, Track[], number[]][] = [
	["stereo first, stereo default", [aac(true), apac(false)], [1]],
	["stereo first, spatial default", [aac(false), apac(true)], [1]],
	["stereo first, both default", [aac(true), apac(true)], [1]],
	["spatial first, stereo default", [apac(false), aac(true)], [0]],
	["spatial first, spatial default", [apac(true), aac(false)], [0]],
	["spatial first, both default", [apac(true), aac(true)], [0]],
];

describe("iPhone videos with a spatial audio track", () => {
	test.each(layouts)(
		"reads the stereo track: %s",
		async (name, tracks, undecodable) => {
			const path = writeMov(name.replaceAll(/\W+/g, "-"), tracks);
			const metadata = await probeVideoFile(path);
			expect(metadata).toMatchObject({
				audioCodec: "aac",
				audioChannels: 2,
				undecodableAudioTracks: undecodable,
			});

			const output = await processVideo(path, metadata);
			try {
				expect(audioTracks(output.path)).toEqual(["aac,2"]);
			} finally {
				await output.cleanup();
			}
		},
	);

	test.each(layouts)(
		"extracts the stereo track for captions: %s",
		async (name, tracks, undecodable) => {
			const path = writeMov(`captions-${name.replaceAll(/\W+/g, "-")}`, tracks);
			const found = await inspectAudioTracks(path);
			expect(found).toEqual({
				hasAudio: true,
				undecodableAudioTracks: undecodable,
			});

			const mp3 = join(directory, "captions.mp3");
			writeFileSync(mp3, await extractAudio(path, found));
			expect(audioTracks(mp3)).toEqual(["mp3,2"]);
			const { stream } = extractAudioStream(path, found);
			writeFileSync(mp3, await new Response(stream).bytes());
			expect(audioTracks(mp3)).toEqual(["mp3,2"]);
		},
	);

	test.each([
		["whole video", null],
		["first slice", { startSeconds: 0, durationSeconds: 1 }],
	])("puts the stereo track in the HLS ladder: %s", async (name, range) => {
		const path = writeMov(`ladder-${name.replace(" ", "-")}`, [
			apac(true),
			aac(false),
		]);
		const ladder = await encodeHlsLadder(path, await probeVideoFile(path), {
			range,
			includeAudio: true,
		});
		try {
			const audio = ladder.files.find((file) => file.name === "audio.m4s");
			expect(audioTracks(audio?.path ?? "")).toEqual(["aac,2"]);
		} finally {
			await ladder.cleanup();
		}
	});

	test("keeps the stereo track of a trimmed video", async () => {
		const path = join(directory, "trimmed.mov");
		const whole = writeMov("untrimmed", [apac(true), aac(false)]);
		trimFilm(whole, path, [[0.5, 1]]);
		expect(await holdsHiddenMedia(whole)).toBe(false);
		expect(await holdsHiddenMedia(path)).toBe(true);

		const output = await processVideo(path, await probeVideoFile(path));
		try {
			expect(audioTracks(output.path)).toEqual(["aac,2"]);
			expect((await probeVideoFile(output.path)).duration).toBeCloseTo(0.5, 1);
		} finally {
			await output.cleanup();
		}
	});

	test("leaves other files as they were", async () => {
		const single = await probeVideoFile(writeMov("single", [aac(true)]));
		expect(single).not.toHaveProperty("undecodableAudioTracks");
		const two = await probeVideoFile(
			writeMov("two-readable", [aac(false), aac(true)]),
		);
		expect(two).not.toHaveProperty("undecodableAudioTracks");
	});

	test("does not turn a file with only spatial audio into a silent one", async () => {
		const path = writeMov("only-spatial", [apac(true)]);
		const metadata = await probeVideoFile(path);
		expect(metadata).not.toHaveProperty("undecodableAudioTracks");
		expect(metadata).toMatchObject({ audioCodec: null, audioChannels: 4 });
		await expect(processVideo(path, metadata)).rejects.toThrow(
			"no decoder found",
		);
	});
});
