// @vitest-environment jsdom

import { type ButtonHTMLAttributes, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { trackEvent } from "@/app/utils/analytics";
import { SpeedController } from "@/components/tools/SpeedController";
import { TrimmingTool } from "@/components/tools/TrimmingTool";
import { resolveMediaDuration } from "@/lib/media-duration";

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

const nextSeeked = (video: HTMLVideoElement) =>
	new Promise((resolve) =>
		video.addEventListener("seeked", resolve, { once: true }),
	);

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

	it.each([Number.NaN, 0, -1])(
		"rejects a duration of %s without seeking",
		async (duration) => {
			const video = document.createElement("video");
			Object.defineProperty(video, "duration", { value: duration });
			const seek = vi.spyOn(video, "currentTime", "set");
			await expect(resolveMediaDuration(video)).rejects.toThrow(UNREADABLE);
			expect(seek).not.toHaveBeenCalled();
		},
	);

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

	it.each(["error", "emptied"])(
		"rejects if the video fires %s while its duration is being read",
		async (type) => {
			const video = document.createElement("video");
			withoutDuration(video);
			const result = resolveMediaDuration(video);
			video.dispatchEvent(new Event(type));
			await expect(result).rejects.toThrow(UNREADABLE);
			expect(video.seeking).toBe(true);
		},
	);

	it("rejects once the seek ends without finding a duration", async () => {
		const video = document.createElement("video");
		const seeks = withoutDuration(video, { found: Number.POSITIVE_INFINITY });
		await expect(resolveMediaDuration(video)).rejects.toThrow(UNREADABLE);
		expect(seeks).toEqual([PAST_THE_END]);
	});

	it("rejects if the browser ignores the seek", async () => {
		const video = document.createElement("video");
		withoutDuration(video);
		Object.defineProperty(video, "seekable", { value: { length: 0 } });
		await expect(resolveMediaDuration(video)).rejects.toThrow(UNREADABLE);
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
		["looking for the end", 0, [PAST_THE_END]],
		["rewinding", 1, [PAST_THE_END, 0]],
	])(
		"clears its timer and listeners when aborted while %s",
		async (_, finishedSeeks, expected) => {
			vi.useFakeTimers();
			const video = document.createElement("video");
			const seeks = withoutDuration(video);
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
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", false);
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

	afterEach(() => {
		root.unmount();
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

	const open = async (tool: typeof SpeedController | typeof TrimmingTool) => {
		root.render(createElement(tool));
		await vi.waitFor(() => expect(fileInput()).not.toBeNull());
	};

	const selectFile = (name = "recording.webm") => {
		const input = fileInput();
		if (!input) throw new Error("Missing file input");
		Object.defineProperty(input, "files", {
			configurable: true,
			value: [new File(["webm"], name, { type: "video/webm" })],
		});
		input.dispatchEvent(new Event("change", { bubbles: true }));
	};

	const openInTrimTool = async () => {
		await open(TrimmingTool);
		selectFile();
		const preview = container.querySelector("video") as HTMLVideoElement;
		await vi.waitFor(() =>
			expect(preview.getAttribute("src")).toBe("blob:tool-1"),
		);
		return preview;
	};

	const selectInSpeedTool = async (name: string) => {
		const count = createdVideos.length;
		selectFile(name);
		return await vi.waitFor(() => {
			const probe = createdVideos[count];
			if (probe?.preload !== "metadata") throw new Error("Missing probe");
			return probe;
		});
	};

	const processInSpeedTool = async () => {
		await open(SpeedController);
		selectFile();
		await vi.waitFor(() =>
			expect(container.textContent).toContain("recording.webm"),
		);
		Array.from(container.querySelectorAll("button"))
			.find((button) => button.textContent?.includes("Speed Up Video"))
			?.click();
		return createdVideos.findLast(
			(video) => video.preload !== "metadata",
		) as HTMLVideoElement;
	};

	it("lets the trim tool open it instead of loading forever", async () => {
		const preview = await openInTrimTool();
		preview.dispatchEvent(new Event("loadedmetadata"));

		await vi.waitFor(() =>
			expect(container.textContent).toContain("Duration: 0:03"),
		);
		expect(container.textContent).not.toContain("Loading video...");
		expect(preview.currentTime).toBe(0);
	});

	it.each([
		["the header says 0", 0],
		["seeking finds 0", Number.POSITIVE_INFINITY],
	])("lets the trim tool try another file when %s", async (_, duration) => {
		const preview = await openInTrimTool();
		withoutDuration(preview, { duration, found: 0 });
		preview.dispatchEvent(new Event("loadedmetadata"));

		await vi.waitFor(() =>
			expect(container.textContent).toContain(
				"Could not read the video's length. Please try a different file.",
			),
		);
		expect(container.textContent).not.toContain("Loading video...");
		expect(unloaded).toContain(preview);
		expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:tool-1");

		selectFile("another.webm");
		await vi.waitFor(() =>
			expect(preview.getAttribute("src")).toBe("blob:tool-2"),
		);
		withoutDuration(preview);
		preview.dispatchEvent(new Event("loadedmetadata"));
		await vi.waitFor(() =>
			expect(container.textContent).toContain("Duration: 0:03"),
		);
	});

	it("keeps the trim tool's own message when the video fails to load", async () => {
		vi.spyOn(console, "error").mockImplementation(() => {});
		const preview = await openInTrimTool();
		preview.dispatchEvent(new Event("loadedmetadata"));
		preview.dispatchEvent(new Event("error"));

		await vi.waitFor(() => expect(fileInput()).not.toBeNull());
		expect(container.textContent).toContain(
			"Failed to load video. Please try a different file or format.",
		);
	});

	it("stops the trim tool reading the duration when it unmounts", async () => {
		const preview = await openInTrimTool();
		preview.dispatchEvent(new Event("loadedmetadata"));
		root.unmount();

		await nextSeeked(preview);
		expect(seeksByVideo.get(preview)).toEqual([PAST_THE_END]);
	});

	it("shows the speed tool its real duration", async () => {
		await open(SpeedController);
		const probe = await selectInSpeedTool("recording.webm");
		probe.dispatchEvent(new Event("loadedmetadata"));

		await vi.waitFor(() =>
			expect(container.textContent).toContain("Duration: 0:03"),
		);
		expect(container.textContent).toContain("Estimated output duration: 0:02");
	});

	it.each([
		["the header says 0", 0],
		["seeking finds 0", Number.POSITIVE_INFINITY],
	])("has the speed tool report a file when %s", async (_, duration) => {
		vi.spyOn(console, "error").mockImplementation(() => {});
		const video = await processInSpeedTool();
		const probe = createdVideos.find(({ preload }) => preload === "metadata");
		if (!probe) throw new Error("Missing probe");
		for (const element of [probe, video]) {
			withoutDuration(element, { duration, found: 0 });
		}
		probe.dispatchEvent(new Event("loadedmetadata"));
		video.dispatchEvent(new Event("canplay"));

		await vi.waitFor(() =>
			expect(container.textContent).toContain(
				"Processing failed: Could not read the video's duration",
			),
		);
		expect(container.textContent).toContain("Resolution: 320x180");
		expect(container.textContent).not.toMatch(/duration:/i);
		expect(unloaded).toContain(video);
		expect(Recorder.instances).toHaveLength(0);
	});

	it("stops the speed tool reading a file once another replaces it", async () => {
		await open(SpeedController);
		const first = await selectInSpeedTool("first.webm");
		first.dispatchEvent(new Event("loadedmetadata"));
		const firstSeeked = nextSeeked(first);
		await selectInSpeedTool("second.webm");
		expect(unloaded).toContain(first);

		await firstSeeked;
		expect(seeksByVideo.get(first)).toEqual([PAST_THE_END]);
		expect(container.textContent).not.toContain("Duration:");
	});

	it("doesn't start recording or report a failure if the speed tool unmounts first", async () => {
		const video = await processInSpeedTool();
		video.dispatchEvent(new Event("canplay"));
		root.unmount();

		await nextSeeked(video);
		expect(seeksByVideo.get(video)).toEqual([PAST_THE_END]);
		expect(Recorder.instances).toHaveLength(0);
		expect(vi.mocked(trackEvent).mock.calls.map(([name]) => name)).toEqual([
			"speed_controller_file_selected",
			"speed_controller_action_started",
		]);
	});

	it("keeps the speed tool to one recording until the video ends", async () => {
		const video = await processInSpeedTool();
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		video.dispatchEvent(new Event("canplay"));
		// Seeking to read the duration makes the browser fire canplay again.
		video.dispatchEvent(new Event("canplay"));
		await vi.advanceTimersByTimeAsync(100);
		video.dispatchEvent(new Event("canplay"));
		await vi.advanceTimersByTimeAsync((REAL_DURATION / 1.5) * 1000);
		expect(Recorder.instances).toHaveLength(1);
		expect(Recorder.instances[0]?.state).toBe("recording");
		expect(video.currentTime).toBe(0);

		video.dispatchEvent(new Event("ended"));
		await vi.advanceTimersByTimeAsync(500);
		vi.useRealTimers();
		await vi.waitFor(() =>
			expect(container.textContent).toContain("Download 1.5x Video"),
		);
		expect(Recorder.instances).toHaveLength(1);
	});
});
