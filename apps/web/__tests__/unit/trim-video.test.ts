import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
	ALL_FORMATS,
	AudioSample,
	BlobSource,
	BufferTarget,
	Conversion,
	EncodedPacketSink,
	EncodedVideoPacketSource,
	Input,
	InputVideoTrack,
	Mp4OutputFormat,
	Output,
} from "mediabunny";
import { afterEach, expect, it, vi } from "vitest";
import { getMp4Trim } from "../../lib/mp4-presentation";
import * as runner from "../../lib/run-media-conversion";
import { trimBrowser } from "../../lib/trim-browser";
import { firstBlock } from "../../lib/trim-sound";
import {
	checkAudio,
	checkFrames,
	plan,
	type Selection,
} from "../../lib/trim-timeline";
import { chooseRate, trimVideo } from "../../lib/trim-video";

import { normalizeVp8Color } from "../../lib/trim-webm";

const part: Selection = {
	begin: 5,
	end: 15,
	sourceRate: 1000000,
	video: [0, 0.02, 0.02, 0.04],
	sound: { first: 0.3, last: 7, count: 335, gap: 0, overlap: 0 },
};

afterEach(() => {
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

it("limits the video rate by source and output size", () => {
	expect(chooseRate(1920, 1080, 800000, false)).toBe(3000000);
	expect(chooseRate(1920, 1080, 3400000, false)).toBe(4080000);
	expect(chooseRate(1920, 1080, 17000000, false)).toBe(6000000);
	expect(chooseRate(1920, 1080, 17000000, true)).toBe(7200000);
	expect(chooseRate(3840, 2160, 13000000, false)).toBe(15600000);
	expect(chooseRate(640, 360, 800000, false)).toBeLessThan(3000000);
});
it("checks both clipped picture edges and the number of pictures", () => {
	expect(() =>
		checkFrames(part.video, [0, 0.02, 0.02, 0.04], 1e-5),
	).not.toThrow();
	expect(() => checkFrames(part.video, [0, 0.02, 0.02, 0.03], 1e-5)).toThrow(
		"end",
	);
	expect(() => checkFrames(part.video, [0, 0.02], 1e-5)).toThrow("count");
	expect(() =>
		checkFrames(part.video, [0.001, 0.019, 0.02, 0.04], 1e-5),
	).toThrow("time");
});
it("checks the sound span independently of the silent ends", () => {
	const trace = { rate: 48000, frames: 336000, sum: 321600 };
	expect(() => checkAudio(part, trace)).not.toThrow();
	expect(() => checkAudio(part, { ...trace, sum: 320000 })).toThrow();
	expect(() => checkAudio(part, { ...trace, frames: 335000 })).toThrow();
	expect(() => checkAudio({ ...part, sound: null }, trace)).toThrow();
	expect(() =>
		checkAudio({ ...part, sound: null }, { sum: 0, frames: 0 }),
	).not.toThrow();
});
it("declines before opening the input if there is no encoder", async () => {
	vi.stubGlobal("VideoEncoder", undefined);
	vi.stubGlobal("AudioEncoder", undefined);
	const file = new File(["a"], "film.mp4");
	const open = vi.spyOn(file, "slice");
	await expect(
		trimVideo(file, 0, 2, {
			previewDuration: 30,
			signal: new AbortController().signal,
			onProgress: vi.fn(),
		}),
	).resolves.toEqual({ decline: "codec" });
	expect(open).not.toHaveBeenCalled();
});
it("preserves cancellation even when the format is unavailable", async () => {
	const signal = AbortSignal.abort(new DOMException("Stopped", "AbortError"));
	await expect(
		trimVideo(new File([], "clip.webm"), 0, 1, {
			previewDuration: 30,
			signal,
			onProgress: vi.fn(),
		}),
	).rejects.toBe(signal.reason);
});

function samples(start: number, length: number, value: number) {
	return new AudioSample({
		format: "f32-planar",
		sampleRate: 48000,
		numberOfChannels: 1,
		data: new Float32Array(length).fill(value),
		timestamp: start / 48000,
	});
}

function take(sample: AudioSample) {
	const data = new Float32Array(sample.numberOfFrames);
	sample.copyTo(data, { planeIndex: 0, format: "f32-planar" });
	sample.close();
	return data;
}

it("keeps a short first decode with the rest of the first AAC block", () => {
	const pack = firstBlock(1024, 0.1, 0, 0.1);
	const one = samples(0, 640, 1);
	const two = samples(640, 800, 2);
	try {
		expect(pack(one)).toBeNull();
		const [first] = pack(two) ?? [];
		if (!first) throw Error("No first block");
		const data = take(first);
		expect(data.length).toBe(2048);
		expect(data.subarray(0, 1024).every((n) => n === 0)).toBe(true);
		expect(data.subarray(1024, 1664).every((n) => n === 1)).toBe(true);
		expect(data.subarray(1664).every((n) => n === 2)).toBe(true);
	} finally {
		one.close();
		two.close();
	}
});

it("fills a late start and an early end with silence and stops at the last selected sample", () => {
	const pack = firstBlock(0, 0.2, 0.03, 0.17);
	const block = samples(1440, 9000, 1);
	try {
		const all = (pack(block) ?? []).flatMap((sample) =>
			Array.from(take(sample)),
		);
		expect(all).toHaveLength(9600);
		expect(all.indexOf(1)).toBe(1440);
		expect(all.lastIndexOf(1)).toBe(8159);
		expect(all.reduce((sum, n) => sum + n, 0)).toBe(6720);
	} finally {
		block.close();
	}
});

it("declines a missing block inside the sound track", () => {
	const pack = firstBlock(0, 1, 0, 1);
	const first = samples(0, 400, 1);
	const after = samples(501, 400, 1);
	try {
		expect(pack(first)).toBeNull();
		expect(() => pack(after)).toThrow("Gap");
	} finally {
		first.close();
		after.close();
	}
});

it("does not wait for a blocked file read after cancel", async () => {
	vi.stubGlobal("VideoEncoder", class {});
	vi.useFakeTimers();
	try {
		vi.spyOn(Input.prototype, "getFormat").mockReturnValue(
			new Promise(() => {}),
		);
		const ctrl = new AbortController();
		const job = trimVideo(new File([], "a.mp4"), 1, 7, {
			previewDuration: 30,
			signal: ctrl.signal,
			onProgress: vi.fn(),
		});
		ctrl.abort();
		await expect(job).rejects.toBe(ctrl.signal.reason);
		expect(vi.getTimerCount()).toBe(0);
	} finally {
		vi.useRealTimers();
	}
});

it("only counts visible time when a file stops making progress", async () => {
	vi.stubGlobal("VideoEncoder", class {});
	vi.useFakeTimers();
	const tab = { hidden: true };
	vi.stubGlobal("document", tab);
	try {
		vi.spyOn(Input.prototype, "getFormat").mockReturnValue(
			new Promise(() => {}),
		);
		const job = trimVideo(new File([], "a.mp4"), 0, 1, {
			previewDuration: 30,
			signal: new AbortController().signal,
			onProgress: vi.fn(),
		});
		await vi.advanceTimersByTimeAsync(32000);
		tab.hidden = false;
		await vi.advanceTimersByTimeAsync(29999);
		expect(vi.getTimerCount()).toBe(1);
		await vi.advanceTimersByTimeAsync(1);
		await expect(job).resolves.toEqual({ decline: "idle" });
		expect(vi.getTimerCount()).toBe(0);
	} finally {
		vi.useRealTimers();
	}
});

it("uses visible time during encoding and cancels the stalled conversion", async () => {
	const file = await movie([0, 0.04, 0.08, 0.12, 0.16, 0.2, 0.24, 0.28]);
	vi.spyOn(InputVideoTrack.prototype, "canDecode").mockResolvedValue(true);
	vi.stubGlobal("VideoEncoder", {
		isConfigSupported: async () => ({ supported: true }),
	});
	const tab = { hidden: true };
	vi.stubGlobal("document", tab);
	const execute = vi.fn(() => new Promise<void>(() => {}));
	const cancel = vi.fn(async () => {});
	vi.spyOn(Conversion, "init").mockResolvedValueOnce(
		Object.assign(Object.create(Conversion.prototype) as Conversion, {
			isValid: true,
			discardedTracks: [],
			execute,
			cancel,
		}),
	);
	vi.useFakeTimers();
	try {
		const job = trimVideo(file, 0, 0.3, {
			previewDuration: 0.32,
			signal: new AbortController().signal,
			onProgress: vi.fn(),
		});
		await vi.advanceTimersByTimeAsync(60000);
		expect(execute).toHaveBeenCalledOnce();
		expect(cancel).not.toHaveBeenCalled();
		tab.hidden = false;
		await vi.advanceTimersByTimeAsync(29999);
		expect(cancel).not.toHaveBeenCalled();
		await vi.advanceTimersByTimeAsync(1);
		await expect(job).resolves.toEqual({ decline: "idle" });
		expect(cancel).toHaveBeenCalledOnce();
		expect(vi.getTimerCount()).toBe(0);
	} finally {
		vi.useRealTimers();
	}
});

it.each(["finalizing", "finalized"] as const)(
	"allows 120 seconds once the output is %s",
	async (state) => {
		const file = await movie([0, 0.04, 0.08, 0.12, 0.16, 0.2, 0.24, 0.28]);
		vi.spyOn(InputVideoTrack.prototype, "canDecode").mockResolvedValue(true);
		vi.stubGlobal("VideoEncoder", {
			isConfigSupported: async () => ({ supported: true }),
		});
		vi.stubGlobal("document", { hidden: false });
		vi.spyOn(Conversion, "init").mockResolvedValueOnce(
			Object.assign(Object.create(Conversion.prototype) as Conversion, {
				isValid: true,
				discardedTracks: [],
			}),
		);
		const run = vi
			.spyOn(runner, "runMediaConversion")
			.mockReturnValue(new Promise(() => {}));
		vi.useFakeTimers();
		try {
			const settled = vi.fn();
			const job = trimVideo(file, 0, 0.3, {
				previewDuration: 0.32,
				signal: new AbortController().signal,
				onProgress: vi.fn(),
			});
			void job.then(settled);
			await vi.advanceTimersByTimeAsync(29000);
			const target = run.mock.calls[0]?.[1];
			if (!target) throw Error("Missing output");
			target.state = state;
			await vi.advanceTimersByTimeAsync(119999);
			expect(settled).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(1);
			expect(settled).toHaveBeenCalledWith({ decline: "idle" });
			expect(vi.getTimerCount()).toBe(0);
		} finally {
			vi.useRealTimers();
		}
	},
);

it("keeps the packet positions when using VP8 playback defaults", async () => {
	const webm = new Blob(
		[
			new Uint8Array([
				0x18, 0x53, 0x80, 0x67, 0x93, 0x16, 0x54, 0xae, 0x6b, 0x8e, 0xae, 0x8c,
				0xe0, 0x8a, 0x55, 0xb0, 0x84, 0x55, 0xb1, 0x81, 0x01, 0x9a, 0x81, 0x01,
			]),
		],
		{ type: "video/webm" },
	);
	const fixed = await normalizeVp8Color(webm);
	const bytes = new Uint8Array(await fixed.arrayBuffer());
	expect(fixed.type).toBe(webm.type);
	expect(fixed.size).toBe(webm.size);
	expect(bytes.slice(14, 16)).toEqual(new Uint8Array([0xec, 0x85]));
	expect(bytes.slice(-3)).toEqual(new Uint8Array([0x9a, 0x81, 0x01]));
	expect(await normalizeVp8Color(fixed)).toBe(fixed);
});

it("checks selection bounds before decoding", async () => {
	vi.stubGlobal("VideoEncoder", class {});
	for (const [begin, end] of [
		[1, 1],
		[-1, 3],
		[4, 2],
		[0, Infinity],
	] as const) {
		const result = await trimVideo(new File(["a"], "a.mov"), begin, end, {
			previewDuration: 30,
			signal: new AbortController().signal,
			onProgress: vi.fn(),
		});
		expect(result).toEqual({ decline: "selection" });
	}
});

it("declines files without a readable container", async () => {
	vi.stubGlobal("VideoEncoder", class {});
	const result = await trimVideo(new File(["a"], "a.mov"), 0, 2, {
		previewDuration: 30,
		signal: new AbortController().signal,
		onProgress: vi.fn(),
	});
	expect(result).toEqual({ decline: "format" });
});

async function movie(
	times: number[],
	transfer?: "pq" | "hlg",
	secondKey?: number,
) {
	const bytes = await readFile(
		join(__dirname, "../fixtures/mp4-with-audio.mp4"),
	);
	const source = new Input({
		source: new BlobSource(new Blob([new Uint8Array(bytes)])),
		formats: ALL_FORMATS,
	});
	try {
		const video = await source.getPrimaryVideoTrack();
		if (!video) throw Error("Missing video");
		const packet = await new EncodedPacketSink(video).getFirstPacket();
		const config = await video.getDecoderConfig();
		if (!config || !packet) throw Error("Missing picture");
		if (transfer)
			Object.assign(config, {
				colorSpace: {
					transfer,
					primaries: "bt2020",
					matrix: "bt2020-ncl",
					fullRange: false,
				},
			});
		const out = new Output({
			format: new Mp4OutputFormat(),
			target: new BufferTarget(),
		});
		const track = new EncodedVideoPacketSource("avc");
		out.addVideoTrack(track);
		await out.start();
		for (const [i, timestamp] of times.entries()) {
			const duration =
				secondKey === undefined
					? (times[i + 1] ?? timestamp + 0.04) - timestamp
					: 0.04;
			await track.add(
				packet.clone({
					timestamp,
					duration,
					type: i && i !== secondKey ? "delta" : "key",
				}),
				i ? undefined : { decoderConfig: config },
			);
		}
		track.close();
		await out.finalize();
		if (!out.target.buffer) throw Error("Missing movie");
		return new File([out.target.buffer], "sample.mp4", { type: "video/mp4" });
	} finally {
		source.dispose();
	}
}

async function attempt(file: File, previewDuration: number) {
	vi.stubGlobal("VideoEncoder", class {});
	vi.stubGlobal("document", { hidden: false });
	return trimVideo(file, 0, 0.3, {
		previewDuration,
		signal: new AbortController().signal,
		onProgress: vi.fn(),
	});
}

it("keeps the recorder for files with a different start time", async () => {
	const file = await movie([0.03, 0.07, 0.11, 0.15, 0.19, 0.23, 0.27]);
	await expect(attempt(file, 0.31)).resolves.toEqual({
		decline: "clock",
		clock: "picture",
	});
});

it("checks the preview duration before decoding", async () => {
	const file = await movie([0, 0.04, 0.08, 0.12, 0.16, 0.2, 0.24, 0.28]);
	await expect(attempt(file, 1)).resolves.toEqual({
		decline: "clock",
		clock: "length",
	});
});

it.each(["pq", "hlg"] as const)(
	"keeps the recorder for %s video",
	async (transfer) => {
		const file = await movie(
			[0, 0.04, 0.08, 0.12, 0.16, 0.2, 0.24, 0.28],
			transfer,
		);
		const decode = vi
			.spyOn(InputVideoTrack.prototype, "canDecode")
			.mockResolvedValue(false);
		try {
			await expect(attempt(file, 0.32)).resolves.toEqual({ decline: "codec" });
			expect(decode).not.toHaveBeenCalled();
		} finally {
			decode.mockRestore();
		}
	},
);

it("respects the audio track duration in the movie presentation", async () => {
	const bytes = await readFile(
		join(__dirname, "../fixtures/mp4-with-audio.mp4"),
	);
	const scale = bytes.readUInt32BE(bytes.indexOf("mvhd") + 16);
	bytes.writeUInt32BE(Math.round(1.93 * scale), bytes.lastIndexOf("elst") + 12);
	const file = new Blob([new Uint8Array(bytes)]);
	const input = new Input({
		formats: ALL_FORMATS,
		source: new BlobSource(file),
	});
	try {
		const sound = await input.getPrimaryAudioTrack();
		if (!sound) throw Error("Missing track");
		const ends = new Map<number, number>();
		const signal = new AbortController().signal;
		await getMp4Trim(file, input, signal, ends);
		const result = await plan(
			await input.getPrimaryVideoTrack(),
			sound,
			{ start: 1, end: 2 },
			signal,
			ends.get(sound.id),
		);
		expect(result.sound?.last).toBeCloseTo(0.93, 5);
		expect(result.end).toBe(2);
	} finally {
		input.dispose();
	}
});

it("plans pictures in presentation order across an open group", async () => {
	const file = await movie([0, 0.04, 0.16, 0.08, 0.12, 0.2], undefined, 2);
	const input = new Input({
		formats: ALL_FORMATS,
		source: new BlobSource(file),
	});
	try {
		const video = await input.getPrimaryVideoTrack();
		const result = await plan(
			video,
			null,
			{ start: 0, end: 0.14 },
			new AbortController().signal,
		);
		expect(result.video.map((t) => Math.round(t * 1000))).toEqual([
			0, 40, 40, 40, 80, 40, 120, 20,
		]);
	} finally {
		input.dispose();
	}
});

it("plans the visible part of a long first picture on a variable-rate track", async () => {
	const file = await movie([0, 0.2, 0.24, 0.28, 0.4, 0.44, 0.5]);
	const input = new Input({
		formats: ALL_FORMATS,
		source: new BlobSource(file),
	});
	try {
		const video = await input.getPrimaryVideoTrack();
		const selection = await plan(
			video,
			null,
			{ start: 0.212, end: 0.416 },
			new AbortController().signal,
		);
		expect(selection.firstPicture).toBeCloseTo(0.2);
		expect(selection.video.map((value) => Math.round(value * 1000))).toEqual([
			0, 28, 28, 40, 68, 120, 188, 16,
		]);
	} finally {
		input.dispose();
	}
});

const mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)";
const chrome = `${mac} Chrome/159.0.1 Safari/537.36`;
const safari = `${mac} Version/27.0 Safari/605.1.15`;
it.each([
	[chrome, 0, "Google Chrome", "chrome"],
	[`${mac} Firefox/159.0`, 0, "", "firefox"],
	[safari, 0, "", "safari"],
	[safari, 5, "", null],
	[chrome, 0, "Chromium", null],
	[`${chrome} Edg/158.0`, 0, "Google Chrome", null],
	[chrome.replace("Macintosh", "Windows"), 0, "Google Chrome", null],
	[`${mac.replace("Macintosh", "X11; Linux")} Firefox/160.0`, 0, "", null],
	["Mozilla/5.0 (iPhone) Version/27.0 Mobile Safari/605.1.15", 0, "", null],
] as const)(
	"chooses the trim path for %s, %i touch points and %s",
	(userAgent, maxTouchPoints, brand, expected) => {
		expect(
			trimBrowser({
				userAgent,
				maxTouchPoints,
				userAgentData: { brands: [{ brand }] },
			}),
		).toBe(expected);
	},
);
