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
	vi.spyOn(EncodedPacketSink.prototype, "getPacket").mockImplementation(
		async (time) =>
			packets
				.filter((p) => p.timestamp <= time)
				.sort((a, b) => b.timestamp - a.timestamp)[0] ?? null,
	);
}

it("copies the last picture in presentation order even if B-frames follow it", async () => {
	const track = await video();
	const packets = [picture(0, 0.1), picture(0.4), picture(0.1), picture(0.3)];
	timeline(...packets);
	const source = new EncodedVideoPacketSource("avc");
	const added = vi.spyOn(source, "add").mockResolvedValue(undefined);
	await keepLastPicture(track, source, -0.02);
	for (const packet of packets)
		await source.add(packet.clone({ timestamp: packet.timestamp + 0.02 }));
	expect(added.mock.calls.map(([packet]) => packet.duration)).toEqual([
		0.1,
		expect.closeTo(0.1),
		0,
		0,
	]);
	expect(added.mock.calls[1]?.[0].data).toEqual(packets[1]?.data);
	expect(packets[1]?.duration).toBe(0);
});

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

it.each([0.04, 0.8, 5])(
	"checks the corrected end after a %s second gap",
	async (gap) => {
		const track = await video();
		const source = track.input;
		const output = new Output({
			format: new Mp4OutputFormat(),
			target: new BufferTarget(),
		});
		const sink = new EncodedPacketSink(track);
		const key = await sink.getFirstPacket();
		if (!key) throw new Error("Missing first picture");
		const videoSource = new EncodedVideoPacketSource("avc");
		output.addVideoTrack(videoSource);
		await output.start();
		const config = await track.getDecoderConfig();
		await videoSource.add(key.clone({ timestamp: 0, duration: gap }), {
			decoderConfig: config ?? undefined,
		});
		await videoSource.add(key.clone({ timestamp: gap, duration: 0 }));
		videoSource.close();
		await output.finalize();
		if (!output.target.buffer) throw new Error("Empty source");
		const input = new Input({
			formats: [MP4],
			source: new BlobSource(new Blob([output.target.buffer])),
		});
		const result = new Output({
			format: new Mp4OutputFormat(),
			target: new BufferTarget(),
		});
		const ends = new Map<number, number>();
		try {
			const conversion = await initVideoConversion(
				{ input, output: result, trim: { start: 0 } },
				ends,
			);
			await conversion.execute();
			if (!result.target.buffer) throw new Error("No result");
			const file = new Blob([result.target.buffer]);
			const mp4 = new Input({ formats: [MP4], source: new BlobSource(file) });
			try {
				const pictureTrack = await mp4.getPrimaryVideoTrack();
				expect(await pictureTrack?.computeDuration()).toBeCloseTo(
					gap + Math.min(gap, 1),
				);
				if (gap > 0.2)
					await expect(
						checkMp4(input, file, { start: 0 }, new AbortController().signal),
					).rejects.toThrow(/incomplete/);
				await checkMp4(
					input,
					file,
					{ start: 0, videoEnds: ends },
					new AbortController().signal,
				);
			} finally {
				mp4.dispose();
			}
		} finally {
			source.dispose();
			input.dispose();
		}
	},
);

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
