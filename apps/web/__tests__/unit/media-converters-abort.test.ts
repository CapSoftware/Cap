import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	convertGifToMp4,
	convertMp4ToMov,
	convertMp4ToWebm,
} from "@/lib/media-converters";

const state = vi.hoisted(() => ({
	abortInAdd: null as AbortController | null,
	cancelOutput: vi.fn().mockResolvedValue(undefined),
	cancelConversion: vi.fn().mockResolvedValue(undefined),
	getFirstTimestamp: vi.fn().mockResolvedValue(0),
	conversionInit: vi.fn(),
	conversionProgressCallback: null as ((progress: number) => void) | null,
}));

vi.mock("mediabunny", () => ({
	ALL_FORMATS: [],
	BlobSource: class {},
	BufferTarget: class {
		buffer = new ArrayBuffer(8);
	},
	Conversion: {
		init: state.conversionInit,
	},
	Input: class {
		getFirstTimestamp = state.getFirstTimestamp;
		dispose() {}
	},
	MovOutputFormat: class {},
	WebMOutputFormat: class {},
	Mp4OutputFormat: class {},
	Output: class {
		target = { buffer: new ArrayBuffer(8) };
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
	canEncodeVideo: async () => true,
}));

beforeEach(() => {
	state.abortInAdd = null;
	state.cancelOutput.mockClear();
	state.cancelConversion.mockClear();
	state.getFirstTimestamp.mockClear();
	state.conversionInit.mockReset();
	state.conversionProgressCallback = null;
});

afterEach(() => {
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

describe("media-converters abort handling", () => {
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
			execute: async () => {},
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
				video: { codec: "vp8" },
			}),
		);
		expect(out.type).toBe("video/webm");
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

	it.each([convertMp4ToMov, convertMp4ToWebm])(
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
