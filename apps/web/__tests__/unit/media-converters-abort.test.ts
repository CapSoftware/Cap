import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { convertGifToMp4, convertMp4ToMov } from "@/lib/media-converters";

const state = vi.hoisted(() => ({
	dispose: vi.fn(),
	abortInAdd: null as AbortController | null,
	cancelOutput: vi.fn().mockResolvedValue(undefined),
	cancelConversion: vi.fn().mockResolvedValue(undefined),
	getTrim: vi.fn(),
	getFirstTimestamp: vi.fn().mockResolvedValue(0),
	conversionInit: vi.fn(),
	conversionProgressCallback: null as ((progress: number) => void) | null,
}));

vi.mock("@/lib/mp4-presentation", () => ({ getMp4Trim: state.getTrim }));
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
		dispose = state.dispose;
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
	state.dispose.mockClear();
	state.cancelOutput.mockClear();
	state.cancelConversion.mockClear();
	state.getFirstTimestamp.mockClear();
	state.getTrim.mockReset();
	state.conversionInit.mockReset();
	state.conversionProgressCallback = null;
});

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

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
		expect(state.conversionInit).toHaveBeenCalledWith(
			expect.objectContaining({
				trim: { start: 0, end: 2 },
				video: { forceTranscode: true },
				audio: { forceTranscode: true },
			}),
		);
	});

	function startTrimmedConversion() {
		vi.useFakeTimers();
		const started = Promise.withResolvers<void>();
		const done = Promise.withResolvers<void>();
		state.getTrim.mockResolvedValueOnce({ start: 0, end: 2 });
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
		const run = convertMp4ToMov(new Blob(["mp4"]), {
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

	it("releases a stalled trimmed conversion without waiting for cancel", async () => {
		const { started, conversion, run } = startTrimmedConversion();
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
		const { started, conversion, done, run } = startTrimmedConversion();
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
