import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { convertGifToMp4, convertMp4ToMov } from "@/lib/media-converters";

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

	it("suppresses convertMp4ToMov progress callbacks after signal is aborted", async () => {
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

		const run = convertMp4ToMov(new Blob(["mp4"], { type: "video/mp4" }), {
			signal: controller.signal,
			onProgress,
		});
		await executeStarted.promise;

		controller.abort();
		state.conversionProgressCallback?.(0.75);

		await expect(run).rejects.toThrow();
		expect(state.cancelConversion).toHaveBeenCalledOnce();
		expect(onProgress).not.toHaveBeenCalled();
	});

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
