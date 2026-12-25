import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
	BlobSource,
	BufferTarget,
	Conversion,
	EncodedPacket,
	EncodedPacketSink,
	EncodedVideoPacketSource,
	Input,
	MP4,
	Mp4OutputFormat,
	Output,
	VideoSample,
	VideoSampleSource,
} from "mediabunny";
import { afterEach, expect, it, vi } from "vitest";
import { initVideoConversion, keepLastPicture } from "@/lib/last-picture";
import { checkMp4 } from "@/lib/mp4-output";

afterEach(() => {
	vi.restoreAllMocks();
});

const picture = (timestamp: number, duration = 0) =>
	new EncodedPacket(new Uint8Array([1]), "key", timestamp, duration);

async function fixture() {
	const bytes = await readFile(
		join(__dirname, "../fixtures/mp4-with-audio.mp4"),
	);
	return new Blob([new Uint8Array(bytes)]);
}

async function video() {
	const input = new Input({
		source: new BlobSource(await fixture()),
		formats: [MP4],
	});
	const track = await input.getPrimaryVideoTrack();
	if (!track) throw new Error("No video track");
	return track;
}

function timeline(...packets: EncodedPacket[]) {
	vi.spyOn(EncodedPacketSink.prototype, "getNextPacket").mockResolvedValue(
		null,
	);
	vi.spyOn(EncodedPacketSink.prototype, "getPacket").mockImplementation(
		async (time) =>
			packets
				.filter((p) => p.timestamp <= time)
				.sort((a, b) => b.timestamp - a.timestamp)[0] ?? null,
	);
}

it("gives only the last encoded sample the preceding gap", async () => {
	const track = await video();
	timeline(picture(0.3), picture(0.33), picture(0.8), picture(0.89));
	const source = new VideoSampleSource({ codec: "avc", bitrate: 500000 });
	const added = vi.spyOn(source, "add").mockResolvedValue(undefined);
	await keepLastPicture(track, source, 0.3);
	for (const timestamp of [0, 0.03, 0.5, 0.59]) {
		const sample = new VideoSample(new Uint8Array(16), {
			format: "RGBA",
			codedWidth: 2,
			codedHeight: 2,
			timestamp,
		});
		try {
			await source.add(sample);
		} finally {
			sample.close();
		}
	}
	expect(added.mock.calls.map(([sample]) => sample.duration)).toEqual([
		0,
		0,
		0,
		expect.closeTo(0.09),
	]);
});

async function makeMovie(times: number[]) {
	const track = await video();
	try {
		const output = new Output({
			format: new Mp4OutputFormat(),
			target: new BufferTarget(),
		});
		const first = await new EncodedPacketSink(track).getFirstPacket();
		if (!first) throw new Error("Missing first picture");
		const source = new EncodedVideoPacketSource("avc");
		output.addVideoTrack(source);
		await output.start();
		const config = await track.getDecoderConfig();
		for (const [i, timestamp] of times.entries()) {
			await source.add(
				first.clone({ timestamp, duration: 0, type: i ? "delta" : "key" }),
				i ? undefined : { decoderConfig: config ?? undefined },
			);
		}
		source.close();
		await output.finalize();
		if (!output.target.buffer) throw new Error("Empty source");
		return Buffer.from(output.target.buffer);
	} finally {
		track.input.dispose();
	}
}

async function remux(bytes: Uint8Array, visibleEnd?: number) {
	const input = new Input({
		formats: [MP4],
		source: new BlobSource(new Blob([new Uint8Array(bytes)])),
	});
	const output = new Output({
		format: new Mp4OutputFormat(),
		target: new BufferTarget(),
	});
	const ends = new Map<number, number>();
	try {
		const track = await input.getPrimaryVideoTrack();
		if (!track) throw new Error("Missing picture");
		const conversion = await initVideoConversion(
			{ input, output, trim: { start: 0 } },
			ends,
			visibleEnd == null ? undefined : new Map([[track.id, visibleEnd]]),
		);
		await conversion.execute();
		if (!output.target.buffer) throw new Error("No result");
		const file = new Blob([output.target.buffer]);
		const result = new Input({ formats: [MP4], source: new BlobSource(file) });
		try {
			const videoTrack = await result.getPrimaryVideoTrack();
			const end = await videoTrack?.computeDuration();
			const signal = new AbortController().signal;
			await checkMp4(input, file, { start: 0, videoEnds: ends }, signal);
			return { end, ends };
		} finally {
			result.dispose();
		}
	} finally {
		input.dispose();
	}
}

it.each([0.04, 0.8, 5])(
	"checks the corrected end after a %s second gap",
	async (gap) => {
		const { end } = await remux(await makeMovie([0, gap]));
		expect(end).toBeCloseTo(gap + Math.min(gap, 1));
	},
);

it.each([1.95, 2 - 1 / 3000, 2])(
	"respects the edit at 2 seconds for a final picture at %s",
	async (timestamp) => {
		const { end, ends } = await remux(await makeMovie([0, 1.45, timestamp]), 2);
		expect(end).toBeCloseTo(2, 5);
		expect(ends.size).toBe(timestamp < 2 ? 1 : 0);
	},
);

it("leaves the last presentation packet alone if B-frames follow it in decode order", async () => {
	const bytes = await makeMovie([0, 0.88, 0.04, 0.08]);
	const stts = bytes.indexOf("stts");
	const ctts = bytes.indexOf("ctts");
	expect(bytes.readUInt32BE(ctts + 8)).toBe(4);
	expect(bytes.readUInt32BE(stts + 8)).toBe(3);
	const step = bytes.readUInt32BE(stts + 16);
	// The muxer infers positive decode gaps. Keep the same PTS with decode times 0, .04, .04, .08.
	bytes.writeUInt32BE(1, stts + 12);
	bytes.writeUInt32BE(0, stts + 24);
	bytes.writeUInt32BE(2, stts + 28);
	bytes.writeUInt32BE(step, stts + 32);
	bytes.writeUInt32BE(0, ctts + 32);
	bytes.writeUInt32BE(0, ctts + 40);
	const { end, ends } = await remux(bytes);
	expect(ends.size).toBe(0);
	expect(end).toBeCloseTo(0.92);
});

it("leaves the source untouched if checking the next decode packet fails", async () => {
	const track = await video();
	timeline(picture(0), picture(0.25));
	vi.spyOn(EncodedPacketSink.prototype, "getNextPacket").mockRejectedValue(
		new Error("No index"),
	);
	const source = new EncodedVideoPacketSource("avc");
	const add = source.add;
	await keepLastPicture(track, source);
	expect(source.add).toBe(add);
});
it("uses the original end if the decoder supplied its own duration", async () => {
	const track = await video();
	const ends = new Map<number, number>();
	const source = new VideoSampleSource({ codec: "avc", bitrate: 500000 });
	const add = vi.spyOn(source, "add").mockResolvedValue(undefined);
	timeline(picture(0), picture(0.8));
	const sample = new VideoSample(new Uint8Array(16), {
		format: "RGBA",
		codedWidth: 2,
		codedHeight: 2,
		timestamp: 0.8,
		duration: 0.04,
	});
	try {
		vi.spyOn(Conversion, "init").mockImplementation(async (config) => {
			config.output.addVideoTrack(source);
			return Object.assign(Object.create(Conversion.prototype) as Conversion, {
				utilizedTracks: [track],
			});
		});
		await initVideoConversion(
			{
				input: track.input,
				output: new Output({
					format: new Mp4OutputFormat(),
					target: new BufferTarget(),
				}),
				trim: { start: 0 },
			},
			ends,
		);
		await source.add(sample);
		expect(add.mock.calls[0]?.[0].duration).toBe(0.04);
		expect(ends.size).toBe(0);
		vi.restoreAllMocks();
		await checkMp4(
			track.input,
			await fixture(),
			{ start: 0, videoEnds: ends },
			new AbortController().signal,
		);
	} finally {
		sample.close();
		track.input.dispose();
	}
});

it("leaves known lengths, a single picture and unreadable ends alone", async () => {
	const track = await video();
	const source = new EncodedVideoPacketSource("avc");
	const add = source.add;
	for (const packets of [[picture(0), picture(1, 0.03)], [picture(0)], []]) {
		timeline(...packets);
		await keepLastPicture(track, source);
		expect(source.add).toBe(add);
		vi.restoreAllMocks();
	}
});

it("goes on unchanged if the index cannot give the last packet", async () => {
	const track = await video();
	const source = new EncodedVideoPacketSource("avc");
	const add = source.add;
	vi.spyOn(EncodedPacketSink.prototype, "getPacket").mockRejectedValue(
		new Error("No index"),
	);
	await keepLastPicture(track, source);
	expect(source.add).toBe(add);
});

it("skips a cut and keeps each track's timing separate", async () => {
	const first = await video();
	const second = await video();
	const output = new Output({
		format: new Mp4OutputFormat(),
		target: new BufferTarget(),
	});
	const sources = [
		new EncodedVideoPacketSource("avc"),
		new EncodedVideoPacketSource("avc"),
	];
	const taps = sources.map((source) =>
		vi.spyOn(source, "add").mockResolvedValue(undefined),
	);

	const init = vi
		.spyOn(Conversion, "init")
		.mockImplementation(async (config) => {
			if (!config.trim?.end)
				for (const source of sources) config.output.addVideoTrack(source);
			return Object.assign(Object.create(Conversion.prototype) as Conversion, {
				utilizedTracks: [first, second],
			});
		});
	vi.spyOn(EncodedPacketSink.prototype, "getNextPacket").mockResolvedValue(
		null,
	);
	const packet = vi.spyOn(EncodedPacketSink.prototype, "getPacket");
	packet
		.mockResolvedValueOnce(picture(3))
		.mockResolvedValueOnce(picture(2.8))
		.mockResolvedValueOnce(picture(2))
		.mockResolvedValueOnce(picture(1.5));
	const options = { input: first.input, output, trim: { start: 0, end: 2 } };
	await initVideoConversion(options);
	expect(packet).not.toHaveBeenCalled();
	expect(sources.map((s) => s.add)).toEqual(taps);

	await initVideoConversion({
		...options,
		output: new Output({
			format: new Mp4OutputFormat(),
			target: new BufferTarget(),
		}),
		trim: { start: 0 },
	});
	await sources[0]?.add(picture(3));
	await sources[1]?.add(picture(2));
	expect(taps.map((t) => t.mock.calls[0]?.[0].duration)).toEqual([
		expect.closeTo(0.2),
		0.5,
	]);
	expect(init).toHaveBeenCalledTimes(2);
});
