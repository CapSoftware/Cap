import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
	BlobSource,
	BufferTarget,
	Conversion,
	Input,
	MP4,
	Mp4OutputFormat,
	Output,
	StreamTarget,
	type StreamTargetChunk,
} from "mediabunny";
import { expect, it, vi } from "vitest";
import { checkMp4, createMediaOutput } from "@/lib/mp4-output";

async function checkResult(options: {
	audio?: boolean;
	soundOnly?: boolean;
	sound?: { start: number; end: number };
	trimEnd?: number;
	end?: number;
	delay?: number;
	alternativeEnd?: number;
}) {
	const bytes = await readFile(
		join(__dirname, "../fixtures/mp4-with-audio.mp4"),
	);
	const input = new Input({
		source: new BlobSource(new Blob([new Uint8Array(bytes)])),
		formats: [MP4],
	});
	try {
		const output = new Output({
			format: new Mp4OutputFormat(),
			target: new BufferTarget(),
		});
		const conversion = await Conversion.init({
			input,
			output,
			trim: { start: Math.min(await input.getFirstTimestamp(), 0) },
			audio: { discard: options.audio === false },
			video: { discard: options.soundOnly },
			showWarnings: false,
		});
		await conversion.execute();
		if (!output.target.buffer) throw new Error("No MP4");
		const track = await input.getPrimaryAudioTrack();
		if (!track) throw new Error("The source needs sound");
		const video =
			options.alternativeEnd === undefined
				? null
				: await input.getPrimaryVideoTrack();
		const end = options.end;
		if (end !== undefined) {
			const duration = await track.computeDuration();
			track.computeDuration = async () => duration + end;
		}
		const delay = options.delay;
		if (delay !== undefined) {
			const start = await track.getFirstTimestamp();
			track.getFirstTimestamp = async () => start + delay;
		}
		if (options.soundOnly)
			vi.spyOn(input, "getVideoTracks").mockResolvedValue([]);
		const sound = options.sound;
		if (sound) {
			track.getFirstTimestamp = async () => sound.start;
			track.computeDuration = async () => sound.end;
		}
		await checkMp4(
			input,
			new Blob([output.target.buffer]),
			{
				start: Math.min(0, await input.getFirstTimestamp()),
				end: options.trimEnd,
				videoEnds:
					video && options.alternativeEnd !== undefined
						? new Map([[video.id, options.alternativeEnd]])
						: undefined,
			},
			new AbortController().signal,
		);
	} finally {
		vi.restoreAllMocks();
		input.dispose();
	}
}

it("accepts the original end when the muxer used its own picture length", async () => {
	await checkResult({ alternativeEnd: 99 });
});
it("rejects a finished video if the sound track is missing", async () => {
	await expect(checkResult({ audio: false })).rejects.toThrow("incomplete");
});
it("rejects sound that ends more than 200 ms early", async () => {
	await expect(checkResult({ end: 0.22 })).rejects.toThrow("incomplete");
});
it("rejects sound that should start later than the picture", async () => {
	await expect(checkResult({ delay: 0.3 })).rejects.toThrow("incomplete");
});

it("accepts an audio-only movie", async () => {
	await checkResult({ soundOnly: true });
});

it("allows a declared sound track with no packets", async () => {
	await checkResult({ audio: false, sound: { start: 0, end: 0 } });
});

it("allows sound to be absent if it starts after the cut", async () => {
	await checkResult({
		audio: false,
		sound: { start: 2.01, end: 2.05 },
		trimEnd: 2,
	});
});

function captureStream(format: "mp4" | "webm") {
	let stream: WritableStream<StreamTargetChunk> | undefined;
	class Target extends StreamTarget {
		constructor(sink: WritableStream<StreamTargetChunk>) {
			super(sink);
			stream = sink;
		}
	}
	const output = createMediaOutput(Target, format);
	if (!stream) throw new Error("Missing stream");
	return { writer: stream.getWriter(), finish: output.finish };
}

it("keeps WebM data when the muxer rewrites the start of a full block", async () => {
	const { writer, finish } = captureStream("webm");
	const block = new Uint8Array(4 * 1024 * 1024).fill(7);
	await writer.write({ type: "write", position: 0, data: block });
	await writer.write({
		type: "write",
		position: block.length,
		data: new Uint8Array([8]),
	});
	await writer.write({ type: "write", position: 1, data: new Uint8Array([9]) });
	await writer.close();
	const file = finish();
	expect(file.type).toBe("video/webm");
	expect(file.size).toBe(block.length + 1);
	expect(await file.slice(0, 3).bytes()).toEqual(new Uint8Array([7, 9, 7]));
	expect(await file.slice(-2).bytes()).toEqual(new Uint8Array([7, 8]));
});

it("rejects a short block before the last one", async () => {
	const { writer, finish } = captureStream("mp4");
	for (const position of [0, 4 * 1024 * 1024]) {
		await writer.write({ type: "write", position, data: new Uint8Array([1]) });
	}
	await writer.close();
	expect(finish).toThrow("incomplete");
});

it("refuses a WebM with a missing middle block", async () => {
	const { writer, finish } = captureStream("webm");
	const block = new Uint8Array(4 * 1024 * 1024);
	await writer.write({ type: "write", position: 0, data: block });
	await writer.write({
		type: "write",
		position: 2 * block.length,
		data: new Uint8Array([1]),
	});
	await writer.close();
	expect(finish).toThrow("The WebM is incomplete");
});
