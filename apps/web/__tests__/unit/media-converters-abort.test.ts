import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { StreamTargetChunk } from "mediabunny";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	convertGifToMp4,
	convertMp4ToMov,
	convertMp4ToMp3,
	convertMp4ToWebm,
	convertVideoToMp4,
} from "@/lib/media-converters";

const state = vi.hoisted(() => ({
	MatroskaInputFormat: class {},
	stream: null as WritableStream<StreamTargetChunk> | null,
	dispose: vi.fn(),
	abortInAdd: null as AbortController | null,
	cancelOutput: vi.fn().mockResolvedValue(undefined),
	cancelConversion: vi.fn().mockResolvedValue(undefined),
	getTrim: vi.fn(),
	getColorSpace: vi.fn(async () => ({ matrix: "bt709" })),
	getFirstTimestamp: vi.fn().mockResolvedValue(0),
	conversionInit: vi.fn(),
	conversionProgressCallback: null as ((progress: number) => void) | null,
}));

vi.mock("@/lib/mp4-presentation", () => ({ getMp4Trim: state.getTrim }));
vi.mock("mediabunny", () => ({
	ALL_FORMATS: [],
	MatroskaInputFormat: state.MatroskaInputFormat,
	BlobSource: class {},
	BufferTarget: class {
		buffer = new ArrayBuffer(8);
	},
	Conversion: {
		init: state.conversionInit,
	},
	Input: class {
		getFormat = async () => new state.MatroskaInputFormat();
		getFirstTimestamp = state.getFirstTimestamp;
		getPrimaryVideoTrack = async () => ({ getColorSpace: state.getColorSpace });
		getPrimaryAudioTrack = async () => ({ getNumberOfChannels: async () => 2 });
		getTracks = async () => [{}];
		computeDuration = async () => 1;
		dispose = state.dispose;
	},
	MovOutputFormat: class {},
	Mp3OutputFormat: class {},
	WebMOutputFormat: class {},
	Mp4OutputFormat: class {},
	StreamTarget: class {
		constructor(stream: WritableStream<StreamTargetChunk>) {
			state.stream = stream;
		}
	},
	Output: class {
		target = { buffer: new ArrayBuffer(8), on() {} };
		addVideoTrack() {}
		async start() {}
		async finalize() {}
		cancel = state.cancelOutput;
	},
	QUALITY_HIGH: 1,
	VideoSample: class {
		close() {}
	},
	VideoSampleSource: class {
		async add() {
			state.abortInAdd?.abort();
		}
		close() {}
	},
	EncodedPacketSink: class {
		getFirstPacket = async () => ({});
		getPacket = async () => ({});
	},
	canEncodeAudio: async () => true,
	canEncodeVideo: async () => true,
}));

beforeEach(() => {
	state.abortInAdd = null;
	state.stream = null;
	state.dispose.mockClear();
	state.cancelOutput.mockClear();
	state.cancelConversion.mockClear();
	state.getFirstTimestamp.mockReset().mockResolvedValue(0);
	state.getTrim.mockReset();
	state.getColorSpace.mockClear();
	state.conversionInit.mockReset();
	state.conversionProgressCallback = null;
});

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

async function writeWebm() {
	const writer = state.stream?.getWriter();
	if (!writer) throw new Error("Missing WebM stream");
	await writer.write({
		type: "write",
		position: 0,
		data: new Uint8Array([26]),
	});
	await writer.close();
}

describe("media-converters abort handling", () => {
	it("encodes both tracks for an edited MP4", async () => {
		state.getTrim.mockResolvedValueOnce({ start: 0, end: 2 });
		state.conversionInit.mockResolvedValueOnce({
			isValid: true,
			discardedTracks: [],
			execute: vi.fn(),
		});
		await convertMp4ToMov(new Blob(["mp4"]), {
			signal: new AbortController().signal,
			onProgress: vi.fn(),
		});
		expect(state.getColorSpace).toHaveBeenCalledBefore(state.conversionInit);
		expect(state.conversionInit).toHaveBeenCalledWith(
			expect.objectContaining({
				trim: { start: 0, end: 2 },
				video: expect.any(Function),
				audio: { forceTranscode: true },
			}),
		);
		const { video } = state.conversionInit.mock.calls[0]?.[0] ?? {};
		expect(await video({})).toMatchObject({ forceTranscode: true });
	});

	it("does not read playback colour when copying an unedited MP4", async () => {
		state.conversionInit.mockResolvedValueOnce({
			isValid: true,
			discardedTracks: [],
			execute: vi.fn(),
		});
		await convertMp4ToMov(new Blob(["mp4"]), {
			signal: new AbortController().signal,
			onProgress: vi.fn(),
		});
		expect(state.getColorSpace).not.toHaveBeenCalled();
	});

	function startConversion(target: "editedMov" | "webm" | "mp4") {
		vi.useFakeTimers();
		const started = Promise.withResolvers<void>();
		const done = Promise.withResolvers<void>();
		if (target === "editedMov") {
			state.getTrim.mockResolvedValueOnce({ start: 0, end: 2 });
		}
		const conversion = {
			isValid: true,
			discardedTracks: [],
			onProgress: undefined as undefined | ((value: number) => void),
			execute: () => {
				started.resolve();
				return done.promise;
			},
			cancel: vi.fn(() => new Promise<void>(() => {})),
		};
		state.conversionInit.mockResolvedValueOnce(conversion);
		const convert =
			target === "webm"
				? convertMp4ToWebm
				: target === "mp4"
					? convertVideoToMp4
					: convertMp4ToMov;
		const run = convert(new Blob([target === "mp4" ? "webm" : "mp4"]), {
			signal: new AbortController().signal,
			onProgress: vi.fn(),
		});
		return { started, done, conversion, run };
	}

	it("runs an edited export without Promise.withResolvers", async () => {
		const oldPromise = class<T> extends Promise<T> {};
		Object.defineProperty(oldPromise, "withResolvers", { value: undefined });
		vi.stubGlobal("Promise", oldPromise);
		state.getTrim.mockResolvedValueOnce({ start: 0, end: 2 });
		state.conversionInit.mockResolvedValueOnce({
			isValid: true,
			discardedTracks: [],
			execute: vi.fn().mockResolvedValue(undefined),
		});
		const result = await convertMp4ToMov(new Blob(["mp4"]), {
			signal: new AbortController().signal,
			onProgress: vi.fn(),
		});
		expect(result.size).toBe(8);
	});

	it("stops an ordinary WebM export that stops making progress", async () => {
		const { started, conversion, run } = startConversion("webm");
		await started.promise;
		const failed = expect(run).rejects.toThrow(
			"Your browser can't convert this MP4 to WebM. Try the latest Chrome or Edge on a computer.",
		);
		await vi.advanceTimersByTimeAsync(30_000);
		expect(conversion.cancel).toHaveBeenCalledOnce();
		await failed;
		expect(state.dispose).toHaveBeenCalledOnce();
		expect(vi.getTimerCount()).toBe(0);
	});

	it("releases a stalled trimmed conversion without waiting for cancel", async () => {
		const { started, conversion, run } = startConversion("editedMov");
		await started.promise;
		conversion.onProgress?.(0.13);
		const failed = expect(run).rejects.toThrow(
			"Your browser can't convert this trimmed video. Try the latest Chrome or Edge on a computer.",
		);
		await vi.advanceTimersByTimeAsync(29_000);
		expect(conversion.cancel).not.toHaveBeenCalled();
		conversion.onProgress?.(0.13);
		await vi.advanceTimersByTimeAsync(1_000);
		expect(conversion.cancel).toHaveBeenCalledOnce();
		await failed;
		expect(state.dispose).toHaveBeenCalledOnce();
		expect(conversion.onProgress).toBeUndefined();
		expect(vi.getTimerCount()).toBe(0);
	});

	it("lets a slow trimmed conversion finish while progress advances", async () => {
		const { started, conversion, done, run } = startConversion("editedMov");
		await started.promise;
		for (const progress of [0.1, 0.2, 0.3]) {
			await vi.advanceTimersByTimeAsync(20_000);
			conversion.onProgress?.(progress);
		}
		done.resolve();
		expect((await run).size).toBe(8);
		expect(conversion.cancel).not.toHaveBeenCalled();
		expect(state.dispose).toHaveBeenCalledOnce();
		expect(vi.getTimerCount()).toBe(0);
	});

	it.each([
		[320, 180, 280_000],
		[640, 360, 500_000],
		[1920, 1080, 4_500_000],
		[3840, 2160, 18_000_000],
	])("sets the VP8 rate for %i × %i", async (width, height, bitrate) => {
		state.conversionInit.mockResolvedValueOnce({
			isValid: true,
			discardedTracks: [],
			execute: writeWebm,
		});
		await convertMp4ToWebm(new Blob(["mp4"]), {
			signal: new AbortController().signal,
			onProgress: vi.fn(),
		});
		const { video } = state.conversionInit.mock.calls[0]?.[0] ?? {};
		const options = await video({
			getCodedWidth: async () => width,
			getCodedHeight: async () => height,
			getColorSpace: async () => ({ matrix: "bt709" }),
		});
		expect(options).toStrictEqual({
			codec: "vp8",
			bitrate,
			keyFrameInterval: 1.3333,
		});
	});

	it("keeps the AAC priming packet and picture on the same WebM timeline", async () => {
		const { Input, ALL_FORMATS, BufferSource } =
			await vi.importActual<typeof import("mediabunny")>("mediabunny");
		const source = await readFile(
			join(__dirname, "../fixtures/mp4-with-audio.mp4"),
		);
		const mp4 = new Input({
			source: new BufferSource(source),
			formats: ALL_FORMATS,
		});
		const firstAudioTimestamp = await mp4.getFirstTimestamp();
		expect(firstAudioTimestamp).toBeCloseTo(-1024 / 48000, 6);
		expect(await (await mp4.getPrimaryVideoTrack())?.getFirstTimestamp()).toBe(
			0,
		);
		mp4.dispose();
		state.getFirstTimestamp.mockResolvedValueOnce(firstAudioTimestamp);
		state.conversionInit.mockResolvedValueOnce({
			isValid: true,
			discardedTracks: [],
			execute: writeWebm,
		});
		const out = await convertMp4ToWebm(
			new Blob([new Uint8Array(source)], { type: "video/mp4" }),
			{
				signal: new AbortController().signal,
				onProgress: vi.fn(),
			},
		);
		expect(state.conversionInit).toHaveBeenCalledWith(
			expect.objectContaining({
				trim: { start: firstAudioTimestamp },
				audio: { codec: "opus" },
				video: expect.any(Function),
			}),
		);
		expect(out.type).toBe("video/webm");
		expect(out.size).toBe(1);
	});

	it("honors the end when converting a trimmed MP4 to WebM", async () => {
		state.getTrim.mockResolvedValueOnce({ start: 0, end: 2 });
		state.getFirstTimestamp.mockResolvedValueOnce(-1);
		state.conversionInit.mockResolvedValueOnce({
			isValid: true,
			discardedTracks: [],
			execute: writeWebm,
		});
		await convertMp4ToWebm(new Blob(["mp4"]), {
			signal: new AbortController().signal,
			onProgress: vi.fn(),
		});
		expect(state.getColorSpace).not.toHaveBeenCalled();
		expect(state.conversionInit).toHaveBeenCalledWith(
			expect.objectContaining({
				trim: { start: 0, end: 2 },
				video: expect.any(Function),
				audio: { codec: "opus" },
			}),
		);
	});

	it("keeps a long WebM recording alive from track progress without a header length", async () => {
		const { started, conversion, done, run } = startConversion("mp4");
		await started.promise;
		const { video, audio, tracks } =
			state.conversionInit.mock.calls[0]?.[0] ?? {};
		expect(tracks).toBe("all");
		expect(audio.codec).toBe("aac");
		expect(
			await video({
				getCodec: async () => "vp9",
				canBeTransparent: async () => false,
			}),
		).toEqual({
			codec: "avc",
			forceTranscode: true,
		});
		for (const value of [0.001, 0.002, 0.003]) {
			await vi.advanceTimersByTimeAsync(20_000);
			conversion.onProgress?.(value);
		}
		expect(conversion.cancel).not.toHaveBeenCalled();
		const failed = expect(run).rejects.toThrow("convert this WebM to MP4");
		await vi.advanceTimersByTimeAsync(30_000);
		await failed;
		expect(state.dispose).toHaveBeenCalledOnce();
		expect(conversion.cancel).toHaveBeenCalledOnce();
		expect(vi.getTimerCount()).toBe(0);
		done.resolve();
	});

	it("refuses an audible WebM when no AAC encoder is available", async () => {
		const execute = vi.fn();
		state.conversionInit.mockResolvedValueOnce({
			isValid: true,
			execute,
			discardedTracks: [
				{
					reason: "no_encodable_target_codec",
					track: { isVideoTrack: () => false, isAudioTrack: () => true },
				},
			],
		});
		await expect(
			convertVideoToMp4(new Blob(["webm"]), {
				signal: new AbortController().signal,
				onProgress: vi.fn(),
			}),
		).rejects.toThrow(
			"This browser can't create MP4 sound. Try Chrome, Edge or Safari on a computer.",
		);
		expect(execute).not.toHaveBeenCalled();
		expect(state.dispose).toHaveBeenCalledOnce();
	});
	it("rejects WebM output that would lose an audio track", async () => {
		const execute = vi.fn();
		state.conversionInit.mockResolvedValueOnce({
			isValid: true,
			discardedTracks: [
				{ track: { isVideoTrack: () => false, isAudioTrack: () => true } },
			],
			execute,
		});
		await expect(
			convertMp4ToWebm(new Blob(["mp4"]), {
				signal: new AbortController().signal,
				onProgress: vi.fn(),
			}),
		).rejects.toThrow("audio");
		expect(execute).not.toHaveBeenCalled();
	});

	it("rejects immediately when convertMp4ToMov receives an aborted signal", async () => {
		const controller = new AbortController();
		controller.abort();

		await expect(
			convertMp4ToMov(new Blob(["mp4"], { type: "video/mp4" }), {
				signal: controller.signal,
				onProgress: vi.fn(),
			}),
		).rejects.toThrow();

		expect(state.getFirstTimestamp).not.toHaveBeenCalled();
		expect(state.conversionInit).not.toHaveBeenCalled();
	});

	it.each([convertMp4ToMov, convertMp4ToMp3, convertMp4ToWebm])(
		"cancels %s and stops reporting progress on abort",
		async (convert) => {
			const controller = new AbortController();
			const onProgress = vi.fn();
			const executeStarted = Promise.withResolvers<void>();
			const executeDeferred = Promise.withResolvers<void>();

			state.conversionInit.mockResolvedValue({
				isValid: true,
				discardedTracks: [],
				set onProgress(fn: (progress: number) => void) {
					state.conversionProgressCallback = fn;
				},
				execute: () => {
					executeStarted.resolve();
					return executeDeferred.promise;
				},
				cancel: state.cancelConversion.mockImplementation(async () => {
					executeDeferred.resolve();
				}),
			});

			const run = convert(new Blob(["mp4"], { type: "video/mp4" }), {
				signal: controller.signal,
				onProgress,
			});
			await executeStarted.promise;

			controller.abort();
			state.conversionProgressCallback?.(0.75);

			await expect(run).rejects.toThrow();
			expect(state.cancelConversion).toHaveBeenCalledOnce();
			expect(onProgress).not.toHaveBeenCalled();
		},
	);

	it("suppresses convertGifToMp4 progress and cancels output when aborted mid-frame", async () => {
		class MockImageDecoder {
			static async isTypeSupported() {
				return true;
			}
			tracks = { ready: Promise.resolve(), selectedTrack: { frameCount: 2 } };
			completed = Promise.resolve();
			async decode() {
				return {
					image: {
						displayWidth: 120,
						displayHeight: 80,
						duration: 100_000,
						close: vi.fn(),
					},
				};
			}
			close = vi.fn();
		}
		class MockOffscreenCanvas {
			getContext() {
				return {
					fillStyle: "",
					fillRect: vi.fn(),
					drawImage: vi.fn(),
				};
			}
		}

		vi.stubGlobal("ImageDecoder", MockImageDecoder);
		vi.stubGlobal("VideoEncoder", class {});
		vi.stubGlobal("OffscreenCanvas", MockOffscreenCanvas);

		const controller = new AbortController();
		const onProgress = vi.fn();
		state.abortInAdd = controller;

		await expect(
			convertGifToMp4(new File(["GIF89a"], "loop.gif", { type: "image/gif" }), {
				signal: controller.signal,
				onProgress,
			}),
		).rejects.toThrow();

		expect(state.cancelOutput).toHaveBeenCalledOnce();
		expect(onProgress).not.toHaveBeenCalled();
	});
});
