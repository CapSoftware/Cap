// @vitest-environment jsdom

import { act, type ButtonHTMLAttributes, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { trackEvent } from "@/app/utils/analytics";
import { SpeedController } from "@/components/tools/SpeedController";
import { TrimmingTool } from "@/components/tools/TrimmingTool";
import { resolveMediaDuration } from "@/lib/media-duration";

vi.mock("@/lib/tool-audio", () => ({ needsAudioTrack: async () => false }));
vi.mock("@cap/ui", () => ({
	Button: (props: ButtonHTMLAttributes<HTMLButtonElement>) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));

const REAL_DURATION = 3.924;
const PAST_THE_END = Number.MAX_SAFE_INTEGER;
const UNREADABLE = "Could not read the video's duration";

// Behaves like Chrome with a WebM recorded in timeslices: the duration reads
// Infinity until a seek past the end makes the browser scan the file for it,
// and currentTime reads as a seek's target before that seek has finished.
function withoutDuration(
	video: HTMLVideoElement,
	{
		duration = Number.POSITIVE_INFINITY,
		found = REAL_DURATION,
		start = 0,
		seekMs = 0,
	} = {},
) {
	let time = start;
	let pending = 0;
	const seeks: number[] = [];
	Object.defineProperties(video, {
		duration: { configurable: true, get: () => duration },
		seeking: { configurable: true, get: () => pending > 0 },
		seekable: {
			configurable: true,
			get: () => ({ length: 1, start: () => start, end: () => duration }),
		},
		videoWidth: { configurable: true, value: 320 },
		videoHeight: { configurable: true, value: 180 },
		currentTime: {
			configurable: true,
			get: () => time,
			set: (value: number) => {
				seeks.push(value);
				if (video.seekable.length === 0) return;
				time = Math.max(start, Math.min(value, duration));
				pending++;
				setTimeout(() => {
					if (!Object.is(duration, found)) {
						duration = found;
						video.dispatchEvent(new Event("durationchange"));
					}
					setTimeout(() => {
						pending--;
						video.dispatchEvent(new Event("seeked"));
					});
				}, seekMs);
			},
		},
	});
	return seeks;
}

// Behaves like Safari with the same file: the duration reads NaN until the
// whole file has been read. Model a browser that stops at the metadata.
function inSafari(video: HTMLVideoElement) {
	const seeks = withoutDuration(video, { duration: Number.NaN });
	const finishReading = (duration = REAL_DURATION) => {
		if (video.preload !== "auto") return;
		Object.defineProperty(video, "duration", {
			configurable: true,
			value: duration,
		});
		video.dispatchEvent(new Event("durationchange"));
	};
	return { seeks, finishReading };
}

describe("resolveMediaDuration", () => {
	afterEach(() => {
		vi.useRealTimers();
	});

	it("returns a known duration without seeking", async () => {
		const video = document.createElement("video");
		Object.defineProperty(video, "duration", { value: 12 });
		const seek = vi.spyOn(video, "currentTime", "set");
		await expect(resolveMediaDuration(video)).resolves.toBe(12);
		expect(seek).not.toHaveBeenCalled();
	});

	it.each([0, -1])(
		"rejects a duration of %s without seeking",
		async (duration) => {
			const video = document.createElement("video");
			Object.defineProperty(video, "duration", { value: duration });
			const seek = vi.spyOn(video, "currentTime", "set");
			await expect(resolveMediaDuration(video)).rejects.toThrow(UNREADABLE);
			expect(seek).not.toHaveBeenCalled();
		},
	);

	it("waits for Safari to read the duration instead of seeking", async () => {
		const video = document.createElement("video");
		video.preload = "metadata";
		const { seeks, finishReading } = inSafari(video);
		const result = resolveMediaDuration(video);
		for (const type of ["durationchange", "progress", "loadeddata"]) {
			video.dispatchEvent(new Event(type));
		}
		finishReading();
		await expect(result).resolves.toBe(REAL_DURATION);
		expect(seeks).toEqual([]);
	});

	it.each([0, -1])(
		"rejects if Safari reads a duration of %s",
		async (duration) => {
			const video = document.createElement("video");
			video.preload = "metadata";
			const { seeks, finishReading } = inSafari(video);
			const result = resolveMediaDuration(video);
			finishReading(duration);
			await expect(result).rejects.toThrow(UNREADABLE);
			expect(seeks).toEqual([]);
		},
	);

	it("seeks past the end if the duration changes from NaN to Infinity", async () => {
		const video = document.createElement("video");
		inSafari(video);
		const result = resolveMediaDuration(video);
		const seeks = withoutDuration(video);
		video.dispatchEvent(new Event("durationchange"));
		await expect(result).resolves.toBe(REAL_DURATION);
		expect(seeks).toEqual([PAST_THE_END, 0]);
	});

	it("finds a missing duration by seeking past the end, then rewinds", async () => {
		const video = document.createElement("video");
		const seeks = withoutDuration(video);
		await expect(resolveMediaDuration(video)).resolves.toBe(REAL_DURATION);
		expect(seeks).toEqual([PAST_THE_END, 0]);
		expect(video.seeking).toBe(false);
		expect(video.currentTime).toBe(0);
	});

	it("rewinds to the first seekable position when that isn't zero", async () => {
		const video = document.createElement("video");
		const seeks = withoutDuration(video, { start: 0.5 });
		await expect(resolveMediaDuration(video)).resolves.toBe(REAL_DURATION);
		expect(seeks).toEqual([PAST_THE_END, 0.5]);
		expect(video.currentTime).toBe(0.5);
	});

	it.each([Number.NaN, 0, -1])(
		"rejects as soon as seeking finds a duration of %s",
		async (found) => {
			const video = document.createElement("video");
			const seeks = withoutDuration(video, { found });
			await expect(resolveMediaDuration(video)).rejects.toThrow(UNREADABLE);
			expect(seeks).toEqual([PAST_THE_END]);
			expect(video.seeking).toBe(true);
		},
	);

	it("rejects if the duration is lost while rewinding", async () => {
		const video = document.createElement("video");
		withoutDuration(video);
		const result = resolveMediaDuration(video);
		video.addEventListener("durationchange", () =>
			Object.defineProperty(video, "duration", { value: Number.NaN }),
		);
		await expect(result).rejects.toThrow(UNREADABLE);
	});

	it.each([
		["error", Number.POSITIVE_INFINITY],
		["emptied", Number.POSITIVE_INFINITY],
		["error", Number.NaN],
		["emptied", Number.NaN],
	])(
		"rejects if the video fires %s while its duration reads %s",
		async (type, duration) => {
			const video = document.createElement("video");
			withoutDuration(video, { duration });
			const result = resolveMediaDuration(video);
			const { seeking } = video;
			video.dispatchEvent(new Event(type));
			await expect(result).rejects.toThrow(UNREADABLE);
			expect(video.seeking).toBe(seeking);
		},
	);

	it("rejects once the seek ends without finding a duration", async () => {
		const video = document.createElement("video");
		const seeks = withoutDuration(video, { found: Number.POSITIVE_INFINITY });
		await expect(resolveMediaDuration(video)).rejects.toThrow(UNREADABLE);
		expect(seeks).toEqual([PAST_THE_END]);
	});

	it("retries an ignored seek when the first range loads", async () => {
		const video = document.createElement("video");
		const seeks = withoutDuration(video);
		const range = { length: 0, start: () => 0 };
		Object.defineProperty(video, "seekable", { value: range });
		const result = resolveMediaDuration(video);
		video.dispatchEvent(new Event("progress"));
		range.length = 1;
		video.dispatchEvent(new Event("loadeddata"));
		await expect(result).resolves.toBe(REAL_DURATION);
		expect(seeks).toEqual([PAST_THE_END, PAST_THE_END, 0]);
	});

	it("accepts a duration that arrives before a seekable range", async () => {
		vi.useFakeTimers();
		const video = document.createElement("video");
		withoutDuration(video);
		Object.defineProperty(video, "seekable", { value: { length: 0 } });
		const result = resolveMediaDuration(video);
		const seek = vi
			.spyOn(video, "currentTime", "set")
			.mockImplementation(() => {
				Object.defineProperty(video, "seeking", { value: true });
			});
		Object.defineProperty(video, "duration", { value: REAL_DURATION });
		video.dispatchEvent(new Event("durationchange"));
		const assertion = expect(result).resolves.toBe(REAL_DURATION);
		await vi.runAllTimersAsync();
		await assertion;
		expect(seek).not.toHaveBeenCalled();
	});

	it("times out if the recording never becomes seekable", async () => {
		vi.useFakeTimers();
		const video = document.createElement("video");
		withoutDuration(video);
		Object.defineProperty(video, "seekable", { value: { length: 0 } });
		const assertion = expect(
			resolveMediaDuration(video, { timeoutMs: 1000 }),
		).rejects.toThrow(UNREADABLE);
		await vi.advanceTimersByTimeAsync(1000);
		await assertion;
	});

	it("gives up on a seek that never ends", async () => {
		vi.useFakeTimers();
		const video = document.createElement("video");
		withoutDuration(video, { seekMs: 60_000 });
		const result = resolveMediaDuration(video, { timeoutMs: 1000 });
		const assertion = expect(result).rejects.toThrow(UNREADABLE);
		await vi.advanceTimersByTimeAsync(1000);
		await assertion;
	});

	it.each([
		["finding the duration", REAL_DURATION],
		["finding nothing usable", 0],
	])("clears its timer and listeners after %s", async (_, found) => {
		vi.useFakeTimers();
		const video = document.createElement("video");
		withoutDuration(video, { found });
		const add = vi.spyOn(video, "addEventListener");
		const remove = vi.spyOn(video, "removeEventListener");
		const result = resolveMediaDuration(video).catch(() => null);
		await vi.advanceTimersByTimeAsync(10);
		await result;
		expect(vi.getTimerCount()).toBe(0);
		for (const [type, listener] of add.mock.calls) {
			expect(remove).toHaveBeenCalledWith(type, listener);
		}
	});

	it("does nothing if it is already aborted", async () => {
		const video = document.createElement("video");
		const seeks = withoutDuration(video);
		const signal = AbortSignal.abort();
		await expect(resolveMediaDuration(video, { signal })).rejects.toBe(
			signal.reason,
		);
		expect(seeks).toEqual([]);
	});

	it.each([
		["looking for the end", Number.POSITIVE_INFINITY, 0, [PAST_THE_END]],
		["rewinding", Number.POSITIVE_INFINITY, 1, [PAST_THE_END, 0]],
		["waiting for Safari", Number.NaN, 0, []],
	])(
		"clears its timer and listeners when aborted while %s",
		async (_, duration, finishedSeeks, expected) => {
			vi.useFakeTimers();
			const video = document.createElement("video");
			const seeks = withoutDuration(video, { duration });
			const add = vi.spyOn(video, "addEventListener");
			const remove = vi.spyOn(video, "removeEventListener");
			const controller = new AbortController();
			const result = resolveMediaDuration(video, { signal: controller.signal });
			for (let i = 0; i < finishedSeeks; i++) vi.advanceTimersToNextTimer();
			const timers = vi.getTimerCount();

			controller.abort();
			expect(vi.getTimerCount()).toBe(timers - 1);
			for (const [type, listener] of add.mock.calls) {
				expect(remove).toHaveBeenCalledWith(type, listener);
			}
			await expect(result).rejects.toBe(controller.signal.reason);
			vi.runAllTimers();
			expect(seeks).toEqual(expected);
		},
	);
});

describe("tools given a WebM without a duration", () => {
	let root: Root;
	let container: HTMLDivElement;
	let createdVideos: HTMLVideoElement[];
	let seeksByVideo: Map<HTMLVideoElement, number[]>;
	let unloaded: Set<HTMLMediaElement>;
	let originalCreate: typeof URL.createObjectURL;
	let originalRevoke: typeof URL.revokeObjectURL;
	let captureStream: PropertyDescriptor | undefined;

	class Recorder {
		static instances: Recorder[] = [];
		static isTypeSupported(type: string) {
			return type === "video/webm";
		}
		state = "inactive";
		ondataavailable: ((event: BlobEvent) => void) | null = null;
		onstop: (() => void) | null = null;
		constructor() {
			Recorder.instances.push(this);
		}
		start() {
			this.state = "recording";
		}
		stop() {
			this.state = "inactive";
			this.ondataavailable?.({
				data: new Blob(["encoded video"], { type: "video/webm" }),
			} as BlobEvent);
			this.onstop?.();
		}
	}

	beforeEach(() => {
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		vi.stubGlobal("MediaRecorder", Recorder);
		vi.stubGlobal("requestAnimationFrame", () => 1);
		vi.stubGlobal("cancelAnimationFrame", vi.fn());
		vi.spyOn(console, "log").mockImplementation(() => {});
		vi.spyOn(console, "warn").mockImplementation(() => {});
		vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
		vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
		unloaded = new Set();
		vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(function (
			this: HTMLMediaElement,
		) {
			if (!this.hasAttribute("src")) unloaded.add(this);
		});
		vi.mocked(trackEvent).mockClear();
		Recorder.instances = [];
		createdVideos = [];
		seeksByVideo = new Map();
		const create = document.createElement.bind(document);
		vi.spyOn(document, "createElement").mockImplementation((tag, options) => {
			const element = create(tag, options);
			if (element instanceof HTMLVideoElement) {
				seeksByVideo.set(element, withoutDuration(element));
				createdVideos.push(element);
			}
			return element;
		});
		vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
			drawImage: vi.fn(),
		} as unknown as CanvasRenderingContext2D);
		captureStream = Object.getOwnPropertyDescriptor(
			HTMLCanvasElement.prototype,
			"captureStream",
		);
		Object.defineProperty(HTMLCanvasElement.prototype, "captureStream", {
			configurable: true,
			value: () => ({ addTrack: vi.fn(), getTracks: () => [] }),
		});
		originalCreate = URL.createObjectURL;
		originalRevoke = URL.revokeObjectURL;
		let urls = 0;
		URL.createObjectURL = () => `blob:tool-${++urls}`;
		URL.revokeObjectURL = vi.fn();
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
	});

	afterEach(async () => {
		await act(async () => root.unmount());
		container.remove();
		URL.createObjectURL = originalCreate;
		URL.revokeObjectURL = originalRevoke;
		if (captureStream) {
			Object.defineProperty(
				HTMLCanvasElement.prototype,
				"captureStream",
				captureStream,
			);
		} else {
			Reflect.deleteProperty(HTMLCanvasElement.prototype, "captureStream");
		}
		vi.useRealTimers();
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
	});

	const fileInput = () =>
		container.querySelector<HTMLInputElement>("input[type=file]");

	const open = (tool: typeof SpeedController | typeof TrimmingTool) =>
		act(async () => root.render(createElement(tool)));

	const fire = (video: HTMLVideoElement, type: string) =>
		act(async () => video.dispatchEvent(new Event(type)));

	const advance = (ms = 100) => act(() => vi.advanceTimersByTimeAsync(ms));

	const selectFile = async (name = "recording.webm") => {
		const input = fileInput();
		if (!input) throw new Error("Missing file input");
		Object.defineProperty(input, "files", {
			configurable: true,
			value: [new File(["webm"], name, { type: "video/webm" })],
		});
		await act(async () =>
			input.dispatchEvent(new Event("change", { bubbles: true })),
		);
	};

	const openInTrimTool = async () => {
		await open(TrimmingTool);
		await selectFile();
		await advance();
		const preview = container.querySelector("video") as HTMLVideoElement;
		expect(preview.getAttribute("src")).toBe("blob:tool-1");
		return preview;
	};

	const selectInSpeedTool = async (name: string) => {
		const count = createdVideos.length;
		await selectFile(name);
		const probe = createdVideos
			.slice(count)
			.find(({ preload }) => preload === "metadata");
		if (!probe) throw new Error("Missing probe");
		return probe;
	};

	const processInSpeedTool = async () => {
		await open(SpeedController);
		const probe = await selectInSpeedTool("recording.webm");
		const button = Array.from(container.querySelectorAll("button")).find(
			({ textContent }) => textContent?.includes("Speed Up Video"),
		);
		await act(async () => button?.click());
		const video = createdVideos.at(-1);
		if (!video || video === probe) throw new Error("Missing video");
		return { probe, video };
	};

	it("lets the trim tool open it instead of loading forever", async () => {
		const preview = await openInTrimTool();
		await fire(preview, "loadedmetadata");
		expect(container.textContent).toContain("Loading video...");

		await advance();
		expect(container.textContent).toContain("Duration: 0:03");
		expect(container.textContent).toContain("Selected segment: 0:00 to 0:03");
		expect(container.textContent).not.toContain("Loading video...");
		expect(preview.currentTime).toBe(0);
	});

	it.each([
		["the header says 0", 0],
		["seeking finds 0", Number.POSITIVE_INFINITY],
	])("lets the trim tool try another file when %s", async (_, duration) => {
		const preview = await openInTrimTool();
		withoutDuration(preview, { duration, found: 0 });
		await fire(preview, "loadedmetadata");
		await advance();
		expect(container.textContent).toContain(
			"Could not read the video's length. Please try a different file.",
		);
		expect(container.textContent).not.toContain("Loading video...");
		expect(unloaded).toContain(preview);
		expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:tool-1");

		await selectFile("another.webm");
		await advance();
		expect(preview.getAttribute("src")).toBe("blob:tool-2");
		withoutDuration(preview);
		await fire(preview, "loadedmetadata");
		await advance();
		expect(container.textContent).toContain("Duration: 0:03");
	});

	it("keeps the trim tool's own message when the video fails to load", async () => {
		vi.spyOn(console, "error").mockImplementation(() => {});
		const preview = await openInTrimTool();
		await fire(preview, "loadedmetadata");
		await fire(preview, "error");
		expect(fileInput()).not.toBeNull();
		expect(container.textContent).toContain(
			"Failed to load video. Please try a different file or format.",
		);
	});

	it("stops the trim tool reading the duration when it unmounts", async () => {
		const preview = await openInTrimTool();
		await fire(preview, "loadedmetadata");
		expect(preview.seeking).toBe(true);
		await act(async () => root.unmount());

		await advance();
		expect(preview.seeking).toBe(false);
		expect(seeksByVideo.get(preview)).toEqual([PAST_THE_END]);
		expect(URL.revokeObjectURL).toHaveBeenCalledTimes(1);
	});

	it("has the trim tool wait for Safari to read the duration", async () => {
		const preview = await openInTrimTool();
		expect(preview.preload).toBe("metadata");
		const { seeks, finishReading } = inSafari(preview);
		await fire(preview, "loadedmetadata");
		await advance();
		expect(container.textContent).toContain("Loading video...");

		await act(async () => finishReading());
		expect(container.textContent).toContain("Duration: 0:03");
		expect(container.textContent).toContain("Selected segment: 0:00 to 0:03");
		expect(container.textContent).not.toContain("Loading video...");
		expect(seeks).toEqual([]);
	});

	it("lets the trim tool try another file if Safari never finds the duration", async () => {
		const preview = await openInTrimTool();
		inSafari(preview);
		await fire(preview, "loadedmetadata");
		await advance(29_000);
		expect(container.textContent).toContain("Loading video...");

		await advance(1000);
		expect(container.textContent).toContain(
			"Could not read the video's length. Please try a different file.",
		);
		expect(container.textContent).not.toContain("Loading video...");
		expect(fileInput()).not.toBeNull();
	});

	it("keeps the end selected first when seeking loads the metadata again", async () => {
		const preview = await openInTrimTool();
		const { finishReading } = inSafari(preview);
		await fire(preview, "loadedmetadata");
		await act(async () => finishReading());
		const [start, end] =
			container.querySelectorAll<HTMLInputElement>("input[type=range]");
		if (!start || !end) throw new Error("Missing trim times");
		const change = async (slider: HTMLInputElement, time: string) => {
			const setter = Object.getOwnPropertyDescriptor(
				HTMLInputElement.prototype,
				"value",
			)?.set;
			if (!setter) throw new Error("Missing range setter");
			setter.call(slider, time);
			await act(async () =>
				slider.dispatchEvent(new Event("input", { bubbles: true })),
			);
		};
		await change(end, "2");
		await change(start, "1");
		await advance();
		await fire(preview, "loadedmetadata");
		expect(container.textContent).toContain("Selected segment: 0:01 to 0:02");
	});

	it("cancels the trim tool's pending length read on unmount", async () => {
		const preview = await openInTrimTool();
		const { finishReading } = inSafari(preview);
		await fire(preview, "loadedmetadata");
		const pending = vi.getTimerCount();
		await act(async () => root.unmount());
		expect(vi.getTimerCount()).toBeLessThan(pending);
		finishReading();
		await advance(30_000);
		expect(URL.revokeObjectURL).toHaveBeenCalledTimes(1);
	});

	it("shows the speed tool its real duration", async () => {
		await open(SpeedController);
		const probe = await selectInSpeedTool("recording.webm");
		await fire(probe, "loadedmetadata");
		await advance();
		expect(container.textContent).toContain("Duration: 0:03");
		expect(container.textContent).toContain("Estimated output duration: 0:02");
		expect(unloaded).toContain(probe);
	});

	it("shows the speed tool the duration once Safari has read it", async () => {
		await open(SpeedController);
		const probe = await selectInSpeedTool("recording.webm");
		const { seeks, finishReading } = inSafari(probe);
		await fire(probe, "loadedmetadata");
		expect(container.textContent).toContain("Resolution: 320x180");
		expect(container.textContent).not.toMatch(/duration:/i);

		await act(async () => finishReading());
		expect(container.textContent).toContain("Duration: 0:03");
		expect(seeks).toEqual([]);
		expect(unloaded).toContain(probe);
	});

	it("shows a message in Speed when the duration is still missing after 30 seconds", async () => {
		vi.spyOn(console, "error").mockImplementation(() => {});
		const { video } = await processInSpeedTool();
		inSafari(video);
		await fire(video, "canplay");
		await advance(29_000);
		expect(container.textContent).toContain("Processing... 0%");
		await advance(1000);
		expect(container.textContent).toContain(
			"Processing failed: Could not read the video's duration",
		);
		expect(Recorder.instances).toHaveLength(0);
		expect(unloaded).toContain(video);
	});

	it("has the speed tool wait for Safari to read the duration before recording", async () => {
		const { video } = await processInSpeedTool();
		const { seeks, finishReading } = inSafari(video);
		await fire(video, "canplay");
		await advance();
		expect(container.textContent).toContain("Processing... 0%");
		expect(Recorder.instances).toHaveLength(0);

		await act(async () => finishReading());
		expect(Recorder.instances).toHaveLength(1);
		expect(Recorder.instances[0]?.state).toBe("recording");
		expect(seeks).toEqual([]);

		await fire(video, "ended");
		await advance(500);
		expect(container.textContent).toContain("Download 1.5x Video");
	});

	it.each([
		["the header says 0", 0],
		["seeking finds 0", Number.POSITIVE_INFINITY],
	])("has the speed tool report a file when %s", async (_, duration) => {
		vi.spyOn(console, "error").mockImplementation(() => {});
		const { probe, video } = await processInSpeedTool();
		for (const element of [probe, video]) {
			withoutDuration(element, { duration, found: 0 });
		}
		await fire(probe, "loadedmetadata");
		await fire(video, "canplay");
		await advance();
		expect(container.textContent).toContain(
			"Processing failed: Could not read the video's duration",
		);
		expect(container.textContent).toContain("Resolution: 320x180");
		expect(container.textContent).not.toMatch(/duration:/i);
		expect(unloaded).toContain(video);
		expect(Recorder.instances).toHaveLength(0);
	});

	it("stops the speed tool reading a file once another replaces it", async () => {
		await open(SpeedController);
		const first = await selectInSpeedTool("first.webm");
		await fire(first, "loadedmetadata");
		expect(first.seeking).toBe(true);
		await selectInSpeedTool("second.webm");
		expect(unloaded).toContain(first);

		await advance();
		expect(first.seeking).toBe(false);
		expect(seeksByVideo.get(first)).toEqual([PAST_THE_END]);
		expect(container.textContent).not.toContain("Resolution:");
	});

	it("doesn't start recording or report a failure if the speed tool unmounts first", async () => {
		const { video } = await processInSpeedTool();
		await fire(video, "canplay");
		expect(video.seeking).toBe(true);
		await act(async () => root.unmount());

		await advance();
		expect(video.seeking).toBe(false);
		expect(seeksByVideo.get(video)).toEqual([PAST_THE_END]);
		expect(Recorder.instances).toHaveLength(0);
		expect(vi.mocked(trackEvent).mock.calls.map(([name]) => name)).toEqual([
			"speed_controller_file_selected",
			"speed_controller_action_started",
		]);
	});

	it("keeps the speed tool to one recording until the video ends", async () => {
		const { video } = await processInSpeedTool();
		await fire(video, "canplay");
		// Seeking to read the duration makes the browser fire canplay again.
		await fire(video, "canplay");
		await advance();
		await fire(video, "canplay");
		await advance((REAL_DURATION / 1.5) * 1000);
		expect(Recorder.instances).toHaveLength(1);
		expect(Recorder.instances[0]?.state).toBe("recording");
		expect(video.currentTime).toBe(0);

		await fire(video, "ended");
		await advance(500);
		expect(container.textContent).toContain("Download 1.5x Video");
		expect(Recorder.instances).toHaveLength(1);
	});
});
