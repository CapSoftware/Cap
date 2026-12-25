import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
	BlobSource,
	BufferTarget,
	Conversion,
	EncodedPacketSink,
	Input,
	MP4,
	Mp4OutputFormat,
	Output,
	StreamTarget,
	type StreamTargetChunk,
} from "mediabunny";
import { expect, it, vi } from "vitest";
import { checkMp4, createMp4Output } from "@/lib/mp4-output";

async function checkResult(options: {
	audio?: boolean;
	soundOnly?: boolean;
	emptySound?: boolean;
	end?: number;
	delay?: number;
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
			audio: { discard: options.audio === false || options.emptySound },
			video: { discard: options.soundOnly },
			showWarnings: false,
		});
		await conversion.execute();
		if (!output.target.buffer) throw new Error("No MP4");
		const track = await input.getPrimaryAudioTrack();
		if (!track) throw new Error("The source needs sound");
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
		if (options.emptySound) {
			vi.spyOn(input, "getAudioTracks").mockImplementationOnce(async () => {
				vi.spyOn(
					EncodedPacketSink.prototype,
					"getFirstPacket",
				).mockResolvedValueOnce(null);
				return [track];
			});
		}
		await checkMp4(
			input,
			new Blob([output.target.buffer]),
			{ start: Math.min(0, await input.getFirstTimestamp()) },
			new AbortController().signal,
		);
	} finally {
		vi.restoreAllMocks();
		input.dispose();
	}
}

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
	await checkResult({ emptySound: true });
});

it("rejects a short block before the last one", async () => {
	let stream: WritableStream<StreamTargetChunk> | undefined;
	class Target extends StreamTarget {
		constructor(sink: WritableStream<StreamTargetChunk>) {
			super(sink);
			stream = sink;
		}
	}
	const output = createMp4Output(Target);
	if (!stream) throw new Error("Missing stream");
	const writer = stream.getWriter();
	for (const position of [0, 4 * 1024 * 1024]) {
		await writer.write({ type: "write", position, data: new Uint8Array([1]) });
	}
	await writer.close();
	expect(output.finish).toThrow("incomplete");
});
