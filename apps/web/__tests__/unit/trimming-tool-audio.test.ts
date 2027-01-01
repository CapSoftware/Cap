// @vitest-environment jsdom

import { act, type ButtonHTMLAttributes, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { trackEvent } from "@/app/utils/analytics";
import { TrimmingTool } from "@/components/tools/TrimmingTool";
import * as toolAudio from "@/lib/tool-audio";
import { trimVideo } from "@/lib/trim-video";

vi.mock("@cap/ui", () => ({
	Button: (props: ButtonHTMLAttributes<HTMLButtonElement>) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("@/lib/trim-video", () => ({ trimVideo: vi.fn() }));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));

class FakeStream {
	tracks: { kind: string }[] = [];
	addTrack(track: { kind: string }) {
		this.tracks.push(track);
	}
}

let recordedStreams: FakeStream[];
let recorder: FakeRecorder;
let speakers: { gain: { value: number }; connect: () => void };

class FakeRecorder {
	static isTypeSupported = () => true;
	state = "inactive";
	ondataavailable?: (event: { data: Blob }) => void;
	requestData = vi.fn();
	onstop?: () => void;
	onerror?: (event: Event) => void;
	onstart?: () => void;
	mimeType: string;
	constructor(stream: FakeStream, options: MediaRecorderOptions) {
		this.mimeType = options.mimeType ?? "";
		recordedStreams.push(stream);
		recorder = this;
	}
	start() {
		this.state = "recording";
		this.onstart?.();
	}
	pause() {
		this.state = "paused";
	}
	resume() {
		this.state = "recording";
	}
	stop() {
		this.state = "inactive";
		this.ondataavailable?.({
			data: new Blob(["trimmed"], { type: "video/mp4" }),
		});
		this.onstop?.();
	}
}

class FakeAudioContext {
	async close() {}
	async resume() {
		this.state = "running";
	}
	state = "running";
	static connected = new WeakSet<HTMLMediaElement>();
	destination = {};
	createMediaElementSource(element: HTMLMediaElement) {
		if (FakeAudioContext.connected.has(element)) {
			throw new DOMException(
				"HTMLMediaElement already connected previously to a different MediaElementSourceNode.",
				"InvalidStateError",
			);
		}
		FakeAudioContext.connected.add(element);
		return { connect: () => {} };
	}
	createGain() {
		speakers = { gain: { value: 1 }, connect: () => {} };
		return speakers;
	}
	createMediaStreamDestination() {
		return {
			context: this,
			stream: { getAudioTracks: () => [{ kind: "audio" }] },
		};
	}
}

let root: Root;
let container: HTMLDivElement;
let originalCreate: typeof URL.createObjectURL;
let originalRevoke: typeof URL.revokeObjectURL;

beforeEach(() => {
	vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
		"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Chrome/159.0 Safari/537.36",
	);
	Object.defineProperty(navigator, "userAgentData", {
		configurable: true,
		value: { brands: [{ brand: "Google Chrome" }] },
	});

	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", false);
	vi.stubGlobal("MediaRecorder", FakeRecorder);
	vi.stubGlobal("AudioContext", FakeAudioContext);
	vi.stubGlobal("requestAnimationFrame", (callback: () => void) =>
		setTimeout(callback, 0),
	);
	vi.spyOn(console, "error").mockImplementation(() => {});
	vi.spyOn(console, "warn").mockImplementation(() => {});
	recordedStreams = [];
	vi.spyOn(document, "hidden", "get").mockReturnValue(false);
	vi.spyOn(HTMLMediaElement.prototype, "readyState", "get").mockReturnValue(2);
	vi.spyOn(HTMLMediaElement.prototype, "duration", "get").mockReturnValue(6);
	let currentTime = 0;
	vi.spyOn(HTMLMediaElement.prototype, "currentTime", "get").mockImplementation(
		() => currentTime,
	);
	vi.spyOn(HTMLMediaElement.prototype, "currentTime", "set").mockImplementation(
		(value) => {
			currentTime = value;
		},
	);
	vi.spyOn(HTMLMediaElement.prototype, "play").mockImplementation(async () => {
		currentTime = 6;
	});
	vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
	vi.spyOn(toolAudio, "needsAudioTrack").mockResolvedValue(true);
	vi.spyOn(HTMLVideoElement.prototype, "videoWidth", "get").mockReturnValue(
		640,
	);
	vi.spyOn(HTMLVideoElement.prototype, "videoHeight", "get").mockReturnValue(
		360,
	);
	vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
		canvas: document.createElement("canvas"),
		drawImage: vi.fn(),
	} as unknown as CanvasRenderingContext2D);
	Object.defineProperty(HTMLCanvasElement.prototype, "captureStream", {
		configurable: true,
		value: () => new FakeStream(),
	});
	originalCreate = URL.createObjectURL;
	originalRevoke = URL.revokeObjectURL;
	URL.createObjectURL = (blob) =>
		blob instanceof File ? `blob:${blob.name}` : "blob:trimmed";
	URL.revokeObjectURL = vi.fn();
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(() => {
	Reflect.deleteProperty(navigator, "userAgentData");
	root.unmount();
	container.remove();
	URL.createObjectURL = originalCreate;
	URL.revokeObjectURL = originalRevoke;
	Reflect.deleteProperty(HTMLCanvasElement.prototype, "captureStream");
	vi.useRealTimers();
	vi.clearAllMocks();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

const button = (label: string) =>
	Array.from(container.querySelectorAll("button")).find(
		(element) => element.textContent === label,
	);

const selectVideo = async (name: string) => {
	await vi.waitFor(() =>
		expect(container.querySelector("input[type=file]")).not.toBeNull(),
	);
	const input = container.querySelector("input[type=file]") as HTMLInputElement;
	Object.defineProperty(input, "files", {
		value: [
			new File(["video"], name, {
				type: name.endsWith(".webm") ? "video/webm" : "video/mp4",
			}),
		],
	});
	input.dispatchEvent(new Event("change", { bubbles: true }));
	await loadPreview(`blob:${name}`);
};

const loadPreview = async (src: string) => {
	const video = container.querySelector("video") as HTMLVideoElement;
	await vi.waitFor(() => expect(video.getAttribute("src")).toBe(src));
	video.dispatchEvent(new Event("loadedmetadata"));
	await vi.waitFor(() => expect(button("Trim Video")).toBeDefined());
};

const trim = async () => {
	button("Trim Video")?.click();
	await vi.waitFor(() =>
		expect(button("Download Trimmed Video")).toBeDefined(),
	);
};

it.each([
	{
		path: "Trim Again",
		next: async () => {
			button("Trim Again")?.click();
			await loadPreview("blob:first.mp4");
		},
	},
	{
		path: "a different video",
		next: async () => {
			button("Trim Again")?.click();
			await loadPreview("blob:first.mp4");
			button("Choose Different Video")?.click();
			await selectVideo("second.mp4");
		},
	},
])("keeps the audio when trimming again after $path", async ({ next }) => {
	root.render(createElement(TrimmingTool));
	await selectVideo("first.mp4");
	await trim();

	await next();
	await trim();

	expect(
		recordedStreams.map(
			(stream) => stream.tracks.filter(({ kind }) => kind === "audio").length,
		),
	).toEqual([1, 1]);
});

it.each([
	{ volume: 0.25, muted: false, heard: 0.25 },
	{ volume: 0.25, muted: true, heard: 0 },
])(
	"records at full volume with the preview at volume $volume, muted $muted",
	async ({ heard, ...preview }) => {
		const { video, start, draw } = await prepareCut();
		Object.assign(video, preview);
		await start();
		expect(recorder.state).toBe("recording");
		expect(video).toMatchObject({ volume: 1, muted: false });
		expect(speakers.gain.value).toBe(heard);
		video.currentTime = 15;
		await act(async () => draw());
		expect(button("Download Trimmed Video")).toBeDefined();
		expect(video).toMatchObject(preview);
		expect(speakers.gain.value).toBe(1);
	},
);

it("restores the preview's volume when the trim fails", async () => {
	const { video, start } = await prepareCut();
	video.volume = 0.25;
	await start();
	await act(async () => {
		video.dispatchEvent(new Event("seeking"));
	});
	expect(container.textContent).toContain("Trimming failed");
	expect(video.volume).toBe(0.25);
	expect(speakers.gain.value).toBe(1);
});

function visibility(hidden: boolean) {
	vi.spyOn(document, "hidden", "get").mockReturnValue(hidden);
	document.dispatchEvent(new Event("visibilitychange"));
}

async function prepareCut(end = "15", startTime = "5") {
	vi.spyOn(HTMLMediaElement.prototype, "duration", "get").mockReturnValue(30);
	root.render(createElement(TrimmingTool));
	await selectVideo("numbers.mp4");
	const video = container.querySelector("video") as HTMLVideoElement;
	const sliders =
		container.querySelectorAll<HTMLInputElement>("input[type=range]");
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	for (const [index, slider] of sliders.entries()) {
		const set = Object.getOwnPropertyDescriptor(
			HTMLInputElement.prototype,
			"value",
		)?.set;
		set?.call(slider, index === 0 ? startTime : end);
		await act(async () => {
			slider.dispatchEvent(new Event("input", { bubbles: true }));
		});
	}
	if (end === "15" && startTime === "5")
		expect(container.textContent).toContain("0:05 to 0:15");
	let time = 0;
	vi.spyOn(video, "currentTime", "get").mockImplementation(() => time);
	vi.spyOn(video, "currentTime", "set").mockImplementation((value) => {
		time = value;
	});
	vi.useFakeTimers();
	let frame: FrameRequestCallback | undefined;
	vi.stubGlobal("requestAnimationFrame", (fn: FrameRequestCallback) => {
		frame = fn;
		return 1;
	});
	vi.stubGlobal("cancelAnimationFrame", () => {
		frame = undefined;
	});
	vi.mocked(trackEvent).mockClear();
	return {
		video,
		start: () =>
			act(async () => {
				button("Trim Video")?.click();
			}),
		draw: () => {
			const run = frame;
			frame = undefined;
			run?.(performance.now());
		},
	};
}

it("pauses a trim while its tab is hidden and finishes at the chosen end", async () => {
	const { video, start, draw } = await prepareCut();
	let playing = false;
	vi.mocked(video.play).mockImplementation(async () => {
		playing = true;
	});
	vi.mocked(video.pause).mockImplementation(() => {
		playing = false;
	});
	const tones: number[] = [];
	function second() {
		if (playing && video.currentTime < 30) {
			if (recorder.state === "recording") tones.push(video.currentTime);
			video.currentTime++;
		}
		vi.advanceTimersByTime(1000);
		if (!document.hidden) draw();
	}
	await start();
	await act(async () => {
		for (let i = 0; i < 7; i++) second();
		expect(video.currentTime).toBe(12);
		visibility(true);
		for (let i = 0; i < 20; i++) second();
	});
	expect(tones.at(-1)).toBe(11);
	expect(button("Download Trimmed Video")).toBeUndefined();
	await act(async () => visibility(false));
	await act(async () => {
		for (let i = 0; i < 3; i++) second();
	});
	expect(tones).toEqual([5, 6, 7, 8, 9, 10, 11, 12, 13, 14]);
	expect(button("Download Trimmed Video")).toBeDefined();
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_completed",
		expect.objectContaining({ wasHidden: true }),
	);
});

it("waits for the first picture of the cut before drawing, recording or playing", async () => {
	const { video, start, draw } = await prepareCut();
	video.currentTime = 22;
	const seeking = vi.spyOn(video, "seeking", "get").mockReturnValue(true);
	const ctx = document.createElement("canvas").getContext("2d");
	await start();
	draw();
	expect(video.pause).toHaveBeenCalled();
	expect(ctx?.drawImage).not.toHaveBeenCalled();
	expect(recordedStreams).toHaveLength(0);
	expect(video.play).not.toHaveBeenCalled();
	seeking.mockReturnValue(false);
	await act(async () => {
		video.dispatchEvent(new Event("seeked"));
	});
	expect(ctx?.drawImage).toHaveBeenCalledWith(
		video,
		0,
		0,
		ctx?.canvas.width,
		ctx?.canvas.height,
	);
	expect(vi.mocked(video.play).mock.invocationCallOrder[0]).toBeGreaterThan(
		vi.mocked(ctx?.drawImage as CanvasRenderingContext2D["drawImage"]).mock
			.invocationCallOrder[0] ?? 0,
	);
	expect(recorder.state).toBe("recording");
});

function withoutPicture() {
	vi.spyOn(HTMLVideoElement.prototype, "videoWidth", "get").mockReturnValue(0);
	vi.spyOn(HTMLVideoElement.prototype, "videoHeight", "get").mockReturnValue(0);
}

it("records an MP4 with sound and no picture", async () => {
	withoutPicture();
	const { video, start, draw } = await prepareCut();
	await start();
	expect(recordedStreams[0]?.tracks).toContainEqual({ kind: "audio" });
	video.currentTime = 15;
	await act(async () => draw());
	expect(button("Download Trimmed Video")).toBeDefined();
});

it("shows a loading error when there is no picture or sound", async () => {
	withoutPicture();
	vi.mocked(toolAudio.needsAudioTrack).mockResolvedValue(false);
	const { start } = await prepareCut();
	await start();
	expect(container.textContent).toContain(
		"Could not load the video. Try again.",
	);
	expect(recordedStreams).toHaveLength(0);
});

it("asks Safari for the last piece of an audio-only recording", async () => {
	safari();
	withoutPicture();
	const { video, start, draw } = await prepareCut();
	const ctx = document.createElement("canvas").getContext("2d");
	if (!ctx) throw new Error("Expected a canvas");
	ctx.canvas.width = 0;
	ctx.canvas.height = 0;
	vi.mocked(ctx.drawImage).mockImplementation((source) => {
		if (source === ctx.canvas)
			throw new DOMException("Empty canvas", "InvalidStateError");
	});
	await start();
	video.currentTime = 15;
	await act(async () => draw());
	expect(recorder.requestData).toHaveBeenCalledOnce();
	await act(async () => {
		recorder.ondataavailable?.({ data: new Blob(["tail"]) });
	});
	expect(button("Download Trimmed Video")).toBeDefined();
});

it("draws a smaller source frame across the whole original canvas", async () => {
	const { video, start, draw } = await prepareCut();
	const ctx = document.createElement("canvas").getContext("2d");
	if (!ctx) throw new Error("Expected a canvas");
	ctx.canvas.width = 640;
	ctx.canvas.height = 360;
	await start();
	vi.spyOn(video, "videoWidth", "get").mockReturnValue(320);
	vi.spyOn(video, "videoHeight", "get").mockReturnValue(180);
	video.currentTime = 8;
	draw();
	expect(ctx.drawImage).toHaveBeenLastCalledWith(video, 0, 0, 640, 360);
});

it.each(["done", "failed", "cancelled"])(
	"cuts at normal speed and restores the preview speed when %s",
	async (outcome) => {
		const { video, start, draw } = await prepareCut();
		video.playbackRate = 0.5;
		if (outcome === "failed")
			vi.mocked(video.play).mockRejectedValueOnce(new Error("blocked"));
		await start();
		expect(video.play).toHaveBeenCalledOnce();
		if (outcome === "failed") {
			expect(trackEvent).toHaveBeenCalledWith(
				"trimming_tool_trim_failed",
				expect.objectContaining({ error: "other" }),
			);
			expect(container.textContent).toContain("Trimming failed:");
		} else {
			expect(video.playbackRate).toBe(1);
			await act(async () => {
				if (outcome === "cancelled")
					window.dispatchEvent(new Event("pagehide"));
				else {
					video.currentTime = 15;
					draw();
				}
			});
			expect(!!button("Download Trimmed Video")).toBe(outcome === "done");
		}
		expect(video.playbackRate).toBe(0.5);
	},
);

it("starts the audio context in the click before waiting for the tracks or the seek", async () => {
	safari();
	const { video, start } = await prepareCut();
	const tracks = Promise.withResolvers<boolean>();
	const order: string[] = [];
	vi.mocked(toolAudio.needsAudioTrack).mockImplementationOnce(() => {
		order.push("read file");
		return tracks.promise;
	});
	vi.stubGlobal(
		"AudioContext",
		class extends FakeAudioContext {
			state = "suspended";
			async resume() {
				order.push("resume");
				await super.resume();
			}
		},
	);
	const source = vi.spyOn(
		FakeAudioContext.prototype,
		"createMediaElementSource",
	);
	await start();
	expect(order).toEqual(["resume", "read file"]);
	expect(source).not.toHaveBeenCalled();
	expect(video.play).not.toHaveBeenCalled();
	await act(async () => {
		await vi.advanceTimersByTimeAsync(6000);
		tracks.resolve(true);
	});
	expect(source).toHaveBeenCalledWith(video);
	expect(video.play).toHaveBeenCalledOnce();
	expect(recordedStreams[0]?.tracks).toContainEqual({ kind: "audio" });
});

it("closes the unused context for a silent file", async () => {
	const { video, start, draw } = await prepareCut();
	const close = vi.spyOn(FakeAudioContext.prototype, "close");
	const source = vi.spyOn(
		FakeAudioContext.prototype,
		"createMediaElementSource",
	);
	vi.mocked(toolAudio.needsAudioTrack).mockResolvedValue(false);
	await start();
	video.currentTime = 15;
	await act(async () => draw());
	expect(close).toHaveBeenCalledOnce();
	expect(source).not.toHaveBeenCalled();
	expect(recordedStreams[0]?.tracks).toEqual([]);
});

it("remembers a hidden tab while waiting for the file", async () => {
	const { video, start, draw } = await prepareCut();
	const tracks = Promise.withResolvers<boolean>();
	vi.mocked(toolAudio.needsAudioTrack).mockReturnValueOnce(tracks.promise);
	await start();
	visibility(true);
	await act(async () => vi.advanceTimersByTimeAsync(25000));
	visibility(false);
	await act(async () => vi.advanceTimersByTimeAsync(19999));
	await act(async () => {
		tracks.resolve(true);
	});
	video.currentTime = 15;
	await act(async () => draw());
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_completed",
		expect.objectContaining({ wasHidden: true }),
	);
});

it("locks the preview and both cut controls until the trim finishes", async () => {
	const { video, start, draw } = await prepareCut();
	const controls = container.querySelectorAll(
		"input[type=range], button[title]",
	);
	expect(controls).toHaveLength(6);
	expect(video.controls).toBe(true);
	await start();
	expect(video.controls).toBe(false);
	for (const control of controls)
		expect(control.matches(":disabled")).toBe(true);
	video.currentTime = 15;
	await act(async () => draw());
	expect(video.controls).toBe(true);
});

it("allows choosing another video during a trim", async () => {
	const { start } = await prepareCut();
	await start();
	const choose = button("Choose Different Video");
	expect(choose?.matches(":disabled")).toBe(false);
	await act(async () => choose?.click());
	expect(recorder.state).toBe("inactive");
	expect(container.querySelector("input[type=file]")).not.toBeNull();
	expect(button("Download Trimmed Video")).toBeUndefined();
});

it("starts trimming at zero after seeked with only metadata loaded", async () => {
	const { video, start } = await prepareCut("10", "0");
	const ready = vi
		.spyOn(video, "readyState", "get")
		.mockReturnValue(HTMLMediaElement.HAVE_METADATA);
	const seek = vi.spyOn(video, "currentTime", "set");
	vi.mocked(video.play).mockImplementationOnce(async () => {
		ready.mockReturnValue(HTMLMediaElement.HAVE_CURRENT_DATA);
	});
	await start();
	expect(seek).toHaveBeenCalledWith(0);
	expect(video.play).not.toHaveBeenCalled();
	await act(async () => video.dispatchEvent(new Event("seeked")));
	expect(video.play).toHaveBeenCalledOnce();
	expect(recorder.state).toBe("recording");
});

it("checks both seek positions when only metadata has loaded", async () => {
	const { video, start } = await prepareCut();
	vi.spyOn(video, "readyState", "get").mockReturnValue(
		HTMLMediaElement.HAVE_METADATA,
	);
	await start();
	for (const time of [11, 12]) {
		video.currentTime = time;
		await act(async () => video.dispatchEvent(new Event("seeked")));
	}
	expect(video.play).not.toHaveBeenCalled();
	expect(recordedStreams).toHaveLength(0);
	expect(container.textContent).toContain(
		"Could not reach the start of the trim.",
	);
});

it("returns to the chosen start if the preview moved during the seek", async () => {
	const { video, start } = await prepareCut();
	const seeking = vi.spyOn(video, "seeking", "get").mockReturnValue(true);
	await start();
	video.currentTime = 12;
	seeking.mockReturnValue(false);
	await act(async () => video.dispatchEvent(new Event("seeked")));
	expect(video.currentTime).toBe(5);
	expect(video.play).toHaveBeenCalledOnce();
});

it("seeks to the chosen start and accepts a rounded playback time", async () => {
	const { video, start } = await prepareCut();
	video.currentTime = 4.9995;
	const seek = vi
		.spyOn(video, "currentTime", "set")
		.mockImplementation((value) => {
			vi.spyOn(video, "currentTime", "get").mockReturnValue(value - 0.03);
		});
	seek.mockClear();
	await start();
	expect(seek).toHaveBeenCalledExactlyOnceWith(5);
	expect(video.play).toHaveBeenCalledOnce();
});

it("accepts the same playback time after two seeks", async () => {
	const { video, start } = await prepareCut();
	const seek = vi.spyOn(video, "currentTime", "set").mockImplementation(() => {
		vi.spyOn(video, "currentTime", "get").mockReturnValue(5.5);
	});
	seek.mockClear();
	await start();
	expect(seek).toHaveBeenCalledTimes(2);
	expect(video.play).toHaveBeenCalledOnce();
});

it("stops if both seeks land well before the chosen start", async () => {
	const { video, start } = await prepareCut();
	const seek = vi.spyOn(video, "currentTime", "set").mockImplementation(() => {
		vi.spyOn(video, "currentTime", "get").mockReturnValue(1);
	});
	seek.mockClear();
	await start();
	expect(seek).toHaveBeenCalledTimes(2);
	expect(video.play).not.toHaveBeenCalled();
	expect(recordedStreams).toHaveLength(0);
	expect(container.textContent).toContain(
		"Could not reach the start of the trim.",
	);
});

it("stops if a second seek cannot reach the chosen start", async () => {
	const { video, start } = await prepareCut();
	const seek = vi
		.spyOn(video, "currentTime", "set")
		.mockImplementationOnce(() => {
			vi.spyOn(video, "currentTime", "get").mockReturnValue(11);
		})
		.mockImplementationOnce(() => {
			vi.spyOn(video, "currentTime", "get").mockReturnValue(12);
		});
	seek.mockClear();
	await start();
	expect(seek).toHaveBeenCalledTimes(2);
	expect(video.play).not.toHaveBeenCalled();
	expect(recordedStreams).toHaveLength(0);
	expect(container.textContent).toContain(
		"Could not reach the start of the trim.",
	);
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_failed",
		expect.objectContaining({ error: "seek" }),
	);
});

it("checks that the first picture is before the chosen end", async () => {
	const { video, start } = await prepareCut("5.1");
	vi.spyOn(video, "currentTime", "set").mockImplementation(() => {
		vi.spyOn(video, "currentTime", "get").mockReturnValue(5.1);
	});
	await start();
	expect(video.play).not.toHaveBeenCalled();
	expect(recordedStreams).toHaveLength(0);
	expect(container.textContent).toContain(
		"Could not reach the start of the trim.",
	);
});

it.each(["playing", "paused"])(
	"stops once when the preview is moved while the trim is %s",
	async (state) => {
		const { video, start } = await prepareCut();
		await start();
		if (state === "paused") await act(async () => visibility(true));
		await act(async () => {
			video.dispatchEvent(new Event("seeking"));
			video.dispatchEvent(new Event("seeking"));
			visibility(false);
			await vi.advanceTimersByTimeAsync(30000);
		});
		expect(recorder.state).toBe("inactive");
		expect(container.textContent).toContain(
			"The video was moved while it was being trimmed. Try again.",
		);
		expect(trackEvent).toHaveBeenCalledWith(
			"trimming_tool_trim_failed",
			expect.objectContaining({ error: "moved" }),
		);
		expect(button("Download Trimmed Video")).toBeUndefined();
		expect(vi.mocked(trackEvent).mock.calls.map(([name]) => name)).toEqual([
			"trimming_tool_trim_started",
			"trimming_tool_trim_failed",
		]);
		expect(vi.getTimerCount()).toBe(0);
	},
);

it.each(["frame", "ended", "return"])(
	"checks for a pending seek before finishing on %s",
	async (path) => {
		safari();
		const { video, start, draw } = await prepareCut();
		vi.mocked(toolAudio.needsAudioTrack).mockResolvedValue(false);
		await start();
		if (path === "return") await act(async () => visibility(true));
		await act(async () => {
			vi.spyOn(video, "seeking", "get").mockReturnValue(true);
			video.currentTime = 20;
			if (path === "frame") draw();
			else if (path === "ended") video.dispatchEvent(new Event("ended"));
			else visibility(false);
			video.dispatchEvent(new Event("seeking"));
			await vi.advanceTimersByTimeAsync(2000);
		});
		expect(container.textContent).toContain(
			"The video was moved while it was being trimmed. Try again.",
		);
		expect(button("Download Trimmed Video")).toBeUndefined();
		expect(recorder.requestData).not.toHaveBeenCalled();
		expect(vi.mocked(trackEvent).mock.calls.map(([name]) => name)).toEqual([
			"trimming_tool_trim_started",
			"trimming_tool_trim_failed",
		]);
		expect(recorder.state).toBe("inactive");
		expect(vi.getTimerCount()).toBe(0);
	},
);

it("turns off picture in picture only during the trim", async () => {
	const { video, start, draw } = await prepareCut();
	expect(video.hasAttribute("disablepictureinpicture")).toBe(false);
	await start();
	expect(video.hasAttribute("disablepictureinpicture")).toBe(true);
	video.currentTime = 15;
	await act(async () => draw());
	expect(video.hasAttribute("disablepictureinpicture")).toBe(false);
});

it("uses the same start deadline for a second seek", async () => {
	const { video, start } = await prepareCut();
	vi.spyOn(video, "seeking", "get").mockReturnValue(true);
	await start();
	await act(async () => vi.advanceTimersByTimeAsync(19000));
	video.currentTime = 13;
	await act(async () => video.dispatchEvent(new Event("seeked")));
	await act(async () => vi.advanceTimersByTimeAsync(1000));
	expect(video.play).not.toHaveBeenCalled();
	expect(container.textContent).toContain("Trimming failed:");
	expect(video.controls).toBe(true);
	expect(container.querySelector(":disabled")).toBeNull();
});

it("allows a slow initial seek before recording", async () => {
	const { video, start } = await prepareCut();
	const seeking = vi.spyOn(video, "seeking", "get").mockReturnValue(true);
	await start();
	await act(async () => vi.advanceTimersByTimeAsync(12000));
	seeking.mockReturnValue(false);
	await act(async () => video.dispatchEvent(new Event("seeked")));
	expect(recordedStreams).toHaveLength(1);
	expect(video.play).toHaveBeenCalledOnce();
});

it("stops before playback when the seek reaches the end of the video", async () => {
	const { video, start } = await prepareCut();
	const seeking = vi.spyOn(video, "seeking", "get").mockReturnValue(true);
	await start();
	seeking.mockReturnValue(false);
	vi.spyOn(video, "ended", "get").mockReturnValue(true);
	vi.spyOn(FakeRecorder.prototype, "stop").mockImplementationOnce(function (
		this: FakeRecorder,
	) {
		this.state = "inactive";
		this.onstop?.();
	});
	await act(async () => video.dispatchEvent(new Event("seeked")));
	expect(video.play).not.toHaveBeenCalled();
	expectRecordingFailure();
	expect(vi.getTimerCount()).toBe(0);
});

it("bounds a seek that never completes", async () => {
	const { video, start } = await prepareCut();
	vi.spyOn(video, "seeking", "get").mockReturnValue(true);
	await start();
	await act(async () => vi.advanceTimersByTimeAsync(19999));
	expect(button("Trim Video")).toBeUndefined();
	await act(async () => vi.advanceTimersByTimeAsync(1));
	expect(recordedStreams).toHaveLength(0);
	expect(button("Trim Video")?.disabled).toBe(false);
	expect(container.textContent).toContain("Trimming failed:");
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_failed",
		expect.objectContaining({ wasHidden: false, error: "timeout" }),
	);
});

it("waits to start if hidden during the seek", async () => {
	const { video, start } = await prepareCut();
	const seeking = vi.spyOn(video, "seeking", "get").mockReturnValue(true);
	await start();
	visibility(true);
	seeking.mockReturnValue(false);
	video.dispatchEvent(new Event("seeked"));
	await act(async () => vi.advanceTimersByTimeAsync(60000));
	expect(recordedStreams).toHaveLength(0);
	await act(async () => visibility(false));
	expect(recorder.state).toBe("recording");
	expect(video.play).toHaveBeenCalledOnce();
});

it("starts cleanly after hiding before the recorder start event", async () => {
	const { video, start } = await prepareCut();
	vi.spyOn(FakeRecorder.prototype, "start").mockImplementationOnce(function (
		this: FakeRecorder,
	) {
		this.state = "recording";
	});
	await start();
	const discarded = recorder;
	video.currentTime = 5.05;
	await act(async () => visibility(true));
	expect(discarded.state).toBe("inactive");
	expect(button("Download Trimmed Video")).toBeUndefined();
	await act(async () => visibility(false));
	expect(recorder).not.toBe(discarded);
	expect(video.currentTime).toBe(5);
	expect(recorder.state).toBe("recording");
});

it.each(["event", "return"])(
	"finishes once at the cut when the last frame is hidden and the end is seen on %s",
	async (mode) => {
		const { video, start } = await prepareCut();
		await start();
		video.currentTime = 14.99;
		visibility(true);
		video.currentTime = 15;
		await act(async () => {
			if (mode === "event") video.dispatchEvent(new Event("ended"));
			visibility(false);
		});
		expect(video.play).toHaveBeenCalledOnce();
		expect(recorder.state).toBe("inactive");
		expect(button("Download Trimmed Video")).toBeDefined();
	},
);

it("resumes the recorder before playback, even after another switch while play is pending", async () => {
	const { video, start } = await prepareCut();
	await start();
	const pending = Promise.withResolvers<void>();
	const play = vi.mocked(video.play);
	play.mockImplementationOnce(() => pending.promise);
	await act(async () => {
		visibility(true);
		visibility(false);
	});
	expect(recorder.state).toBe("recording");
	expect(play).toHaveBeenCalledTimes(2);
	visibility(true);
	await act(async () => {
		pending.resolve();
		await vi.advanceTimersByTimeAsync(60000);
	});
	expect(recorder.state).toBe("paused");
	await act(async () => visibility(false));
	expect(recorder.state).toBe("recording");
	expect(vi.getTimerCount()).toBeGreaterThan(0);
});

it.each(["blocked", "pending"])(
	"discards the cut if playback is %s on return",
	async (reason) => {
		const { video, start } = await prepareCut();
		await start();
		visibility(true);
		const play = vi.mocked(video.play);
		if (reason === "blocked")
			play.mockRejectedValueOnce(new DOMException("denied", "NotAllowedError"));
		else play.mockReturnValueOnce(new Promise(() => {}));
		await act(async () => {
			visibility(false);
			await vi.advanceTimersByTimeAsync(4100);
		});
		expect(button("Download Trimmed Video")).toBeUndefined();
		expect(button("Trim Video")?.disabled).toBe(false);
		expect(container.textContent).toContain("Trimming failed:");
		expect(recorder.state).toBe("inactive");
		expect(trackEvent).toHaveBeenCalledWith(
			"trimming_tool_trim_failed",
			expect.objectContaining({
				wasHidden: true,
				error: "timeout",
			}),
		);
	},
);

function safari() {
	vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
		"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Version/27.0 Safari/605.1.15",
	);
}

it("discards a Safari cut with sound once and keeps the selection", async () => {
	safari();
	const { video, start } = await prepareCut();
	const close = vi.spyOn(FakeAudioContext.prototype, "close");
	const seek = vi.spyOn(HTMLMediaElement.prototype, "currentTime", "set");
	video.playbackRate = 0.5;
	await start();
	await act(async () => visibility(true));
	await act(async () => visibility(false));
	expect(container.textContent).toContain(
		"Trimming failed: The video stopped because you left this tab. Keep it open and try again.",
	);
	expect(container.textContent).toContain("0:05 to 0:15");
	expect(button("Download Trimmed Video")).toBeUndefined();
	expect(button("Trim Video")?.disabled).toBe(false);
	expect(recorder.state).toBe("inactive");
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_failed",
		expect.objectContaining({ wasHidden: true, error: "hidden" }),
	);
	const fresh = container.querySelector("video");
	expect(fresh).not.toBe(video);
	expect(fresh?.src).toBe(video.src);
	seek.mockClear();
	expect(close).toHaveBeenCalledOnce();
	await act(async () => {
		fresh?.dispatchEvent(new Event("loadedmetadata"));
	});
	expect(container.textContent).toContain("0:05 to 0:15");
	expect(
		vi
			.mocked(trackEvent)
			.mock.calls.filter(([event]) => event === "trimming_tool_file_selected"),
	).toHaveLength(0);
	expect(seek).toHaveBeenCalledWith(5);
	expect(fresh?.playbackRate).toBe(0.5);
	await start();
	expect(recordedStreams).toHaveLength(2);
	expect(recordedStreams[1]?.tracks).toContainEqual({ kind: "audio" });
});

it.each([
	["mp4", true, "video/mp4"],
	["mp4", false, "video/mp4"],
	["webm", true, "video/webm;codecs=vp9,opus"],
	["webm", false, "video/webm;codecs=vp9"],
] as const)(
	"uses the matching type for %s with audio %s",
	async (ext, withAudio, expected) => {
		root.render(createElement(TrimmingTool));
		await selectVideo(`numbers.${ext}`);
		vi.mocked(toolAudio.needsAudioTrack).mockResolvedValue(withAudio);
		await trim();
		expect(recorder.mimeType).toBe(expected);
		expect(recorder.requestData).not.toHaveBeenCalled();
		expect(
			recordedStreams[0]?.tracks.some((track) => track.kind === "audio"),
		).toBe(withAudio);
	},
);

it("waits for metadata and keeps the sound when retrying at once in Safari", async () => {
	safari();
	const { start } = await prepareCut();
	await start();
	await act(async () => visibility(true));
	await act(async () => visibility(false));
	const fresh = container.querySelector("video") as HTMLVideoElement;
	const ready = vi.spyOn(fresh, "readyState", "get").mockReturnValue(0);
	Object.defineProperty(fresh, "webkitAudioDecodedByteCount", { value: 0 });
	const capture = vi.spyOn(HTMLCanvasElement.prototype, "captureStream");
	await start();
	expect(capture).not.toHaveBeenCalled();
	ready.mockReturnValue(2);
	await act(async () => {
		fresh.dispatchEvent(new Event("loadedmetadata"));
	});
	expect(recordedStreams).toHaveLength(2);
	expect(recordedStreams[1]?.tracks).toContainEqual({ kind: "audio" });
	expect(container.textContent).toContain("0:05 to 0:15");
});

it("stops waiting if the new preview never loads", async () => {
	const { video, start } = await prepareCut();
	vi.spyOn(video, "readyState", "get").mockReturnValue(0);
	await start();
	await act(async () => vi.advanceTimersByTimeAsync(20001));
	expect(recordedStreams).toHaveLength(0);
	expect(button("Trim Video")?.disabled).toBe(false);
	expect(container.textContent).toContain(
		"Trimming failed: Could not load the video. Try again.",
	);
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_failed",
		expect.objectContaining({ error: "load" }),
	);
});

it("keeps Opus for Firefox when an unreadable file gets a silent audio track", async () => {
	vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Firefox/159.0");
	vi.mocked(toolAudio.needsAudioTrack).mockRestore();
	root.render(createElement(TrimmingTool));
	await selectVideo("unknown.webm");
	await trim();
	expect(recordedStreams[0]?.tracks).toContainEqual({ kind: "audio" });
	expect(recorder.mimeType).toBe("video/webm;codecs=vp9,opus");
});

it("ignores an extra visible event while recording", async () => {
	const { video, start } = await prepareCut();
	await start();
	visibility(false);
	expect(video.play).toHaveBeenCalledOnce();
});

it("clears the timer and listeners when the recorder stops itself", async () => {
	const { video, start } = await prepareCut();
	await start();
	await act(async () => {
		recorder.stop();
		expect(vi.getTimerCount()).toBe(0);
		visibility(true);
		visibility(false);
	});
	await act(async () => vi.advanceTimersByTimeAsync(30000));
	expect(video.play).toHaveBeenCalledOnce();
	expectRecordingFailure();
});

function expectRecordingFailure() {
	expect(button("Download Trimmed Video")).toBeUndefined();
	expect(container.textContent).toContain(
		"Trimming failed: This browser couldn't record the video. Try another browser.",
	);
	expect(vi.mocked(trackEvent).mock.calls.map(([name]) => name)).toEqual([
		"trimming_tool_trim_started",
		"trimming_tool_trim_failed",
	]);
}

it.each(["EncodingError", "InvalidStateError"])(
	"reports a recorder error once and keeps only its name for %s",
	async (name) => {
		const { start } = await prepareCut();
		await start();
		await act(async () => {
			recorder.onerror?.(
				Object.assign(new Event("error"), {
					error: new DOMException("private text", name),
				}),
			);
			recorder.stop();
		});
		expectRecordingFailure();
		expect(trackEvent).toHaveBeenCalledWith(
			"trimming_tool_trim_failed",
			expect.objectContaining({
				error: "recorder",
				recorderErrorName: name,
			}),
		);
		expect(JSON.stringify(vi.mocked(trackEvent).mock.calls)).not.toContain(
			"private text",
		);
	},
);

it("requires a nonempty recording to finish", async () => {
	const { video, start, draw } = await prepareCut();
	await start();
	vi.spyOn(recorder, "stop").mockImplementationOnce(() => {
		recorder.state = "inactive";
		recorder.ondataavailable?.({ data: new Blob() });
		recorder.onstop?.();
	});
	video.currentTime = 15;
	await act(async () => draw());
	expectRecordingFailure();
});

it("waits for audio setup before capturing the canvas", async () => {
	const { start } = await prepareCut();
	const capture = vi.spyOn(HTMLCanvasElement.prototype, "captureStream");
	vi.spyOn(toolAudio, "startToolAudio").mockRejectedValueOnce(
		new Error(toolAudio.audioCaptureError),
	);
	await start();
	expect(container.textContent).toContain(toolAudio.audioCaptureError);
	expect(capture).not.toHaveBeenCalled();
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_failed",
		expect.objectContaining({ error: "audio" }),
	);
});

it("gives the preview a new loading limit when the tab returns", async () => {
	const { video, start } = await prepareCut();
	vi.spyOn(video, "readyState", "get").mockReturnValue(0);
	await start();
	await act(async () => vi.advanceTimersByTimeAsync(18000));
	visibility(true);
	await act(async () => vi.advanceTimersByTimeAsync(25000));
	visibility(false);
	await act(async () => vi.advanceTimersByTimeAsync(19999));
	expect(button("Trim Video")).toBeUndefined();
	await act(async () => vi.advanceTimersByTimeAsync(1));
	expect(container.textContent).toContain(
		"Could not load the video. Try again.",
	);
	expect(vi.getTimerCount()).toBe(0);
});

it("resumes a silent Safari trim", async () => {
	safari();
	const { start } = await prepareCut();
	vi.mocked(toolAudio.needsAudioTrack).mockResolvedValue(false);
	await start();
	visibility(true);
	expect(recorder.state).toBe("paused");
	await act(async () => visibility(false));
	expect(recorder.state).toBe("recording");
});

it("pauses the source and keeps drawing until Safari sends the last piece", async () => {
	safari();
	const { video, start, draw } = await prepareCut();
	await start();
	vi.mocked(video.pause).mockClear();
	recorder.requestData.mockImplementation(() => {
		expect(video.pause).toHaveBeenCalledOnce();
	});
	video.currentTime = 15;
	await act(async () => {
		draw();
		draw();
	});
	expect(recorder.requestData).toHaveBeenCalledOnce();
	expect(recorder.state).toBe("recording");
	expect(button("Download Trimmed Video")).toBeUndefined();
	await act(async () => {
		recorder.ondataavailable?.({ data: new Blob(["tail"]) });
	});
	expect(recorder.state).toBe("inactive");
	expect(button("Download Trimmed Video")).toBeDefined();
});

it("redraws only the canvas if the source clock passes the cut during the Safari flush", async () => {
	safari();
	const { video, start, draw } = await prepareCut();
	const ctx = document.createElement("canvas").getContext("2d");
	if (!ctx) throw new Error("Expected a canvas");
	await start();
	video.currentTime = 14.99;
	draw();
	expect(ctx.drawImage).toHaveBeenLastCalledWith(
		video,
		0,
		0,
		ctx?.canvas.width,
		ctx?.canvas.height,
	);
	vi.mocked(ctx.drawImage).mockClear();
	await act(async () => {
		video.currentTime = 15.056;
		draw();
		video.currentTime = 15.1;
		draw();
	});
	expect(ctx.drawImage).toHaveBeenCalledTimes(2);
	for (const [source] of vi.mocked(ctx.drawImage).mock.calls)
		expect(source).toBe(ctx.canvas);
	await act(async () => {
		recorder.ondataavailable?.({ data: new Blob(["tail"]) });
	});
	expect(button("Download Trimmed Video")).toBeDefined();
});

it("stops after a second if Safari never sends the requested piece", async () => {
	safari();
	const { video, start, draw } = await prepareCut();
	vi.mocked(toolAudio.needsAudioTrack).mockResolvedValue(false);
	await start();
	video.currentTime = 15;
	await act(async () => {
		draw();
		vi.advanceTimersByTime(999);
	});
	expect(recorder.state).toBe("recording");
	await act(async () => {
		vi.advanceTimersByTime(1);
	});
	expect(recorder.state).toBe("inactive");
	expect(button("Download Trimmed Video")).toBeDefined();
});

it("keeps the file if Safari with audio is hidden while flushing", async () => {
	safari();
	const { video, start, draw } = await prepareCut();
	await start();
	video.currentTime = 15;
	await act(async () => {
		draw();
		visibility(true);
		recorder.ondataavailable?.({ data: new Blob() });
	});
	expect(button("Download Trimmed Video")).toBeDefined();
	expect(trackEvent).not.toHaveBeenCalledWith(
		"trimming_tool_trim_failed",
		expect.anything(),
	);
});

it("stops silently when Safari closes during the flush", async () => {
	safari();
	const { video, start, draw } = await prepareCut();
	await start();
	video.currentTime = 15;
	await act(async () => {
		draw();
		window.dispatchEvent(new Event("pagehide"));
		vi.advanceTimersByTime(1200);
	});
	expect(recorder.state).toBe("inactive");
	expect(button("Download Trimmed Video")).toBeUndefined();
	expect(trackEvent).not.toHaveBeenCalledWith(
		"trimming_tool_trim_failed",
		expect.anything(),
	);
});

it("stops immediately if Safari cannot request a final piece", async () => {
	safari();
	const { video, start, draw } = await prepareCut();
	await start();
	recorder.requestData.mockImplementation(() => {
		throw new DOMException("inactive");
	});
	video.currentTime = 15;
	await act(async () => draw());
	expect(button("Download Trimmed Video")).toBeDefined();
});

it.each(["file change", "unmount"])(
	"stops a paused recorder and ignores a later return after %s",
	async (action) => {
		const { video, start } = await prepareCut();
		await start();
		visibility(true);
		expect(recorder.state).toBe("paused");
		await act(async () => {
			if (action === "unmount") {
				root.unmount();
				root = createRoot(container);
			} else button("Choose Different Video")?.click();
		});
		await act(async () => visibility(false));
		expect(recorder.state).toBe("inactive");
		expect(video.play).toHaveBeenCalledOnce();
		expect(button("Download Trimmed Video")).toBeUndefined();
		expect(trackEvent).not.toHaveBeenCalledWith(
			"trimming_tool_trim_completed",
			expect.anything(),
		);
	},
);

it("downloads the inspected file using its own extension without starting a recorder", async () => {
	const { start, video } = await prepareCut();
	vi.stubGlobal("VideoEncoder", class {});
	const blob = new Blob(["file"]);
	vi.mocked(trimVideo).mockImplementationOnce(
		async (_file, _start, _end, { onProgress }) => {
			onProgress(0.4);
			return { blob, type: "webm" };
		},
	);
	const click = vi
		.spyOn(HTMLAnchorElement.prototype, "click")
		.mockImplementation(() => {});
	await start();
	expect(video.play).not.toHaveBeenCalled();
	expect(recordedStreams).toHaveLength(0);
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_completed",
		expect.objectContaining({
			path: "direct",
			cutSeconds: 10,
			outputType: "webm",
		}),
	);
	button("Download Trimmed Video")?.click();
	const link = click.mock.instances[0];
	expect(link).toBeInstanceOf(HTMLAnchorElement);
	if (link instanceof HTMLAnchorElement)
		expect(link.download).toBe("numbers_trimmed.webm");
	expect(container.textContent).toContain("(WEBM)");
});

it("keeps the progress already made while the recorder takes over", async () => {
	const { start, video } = await prepareCut();
	vi.stubGlobal("VideoEncoder", class {});
	vi.mocked(trimVideo).mockImplementationOnce(
		async (_file, _start, _end, { onProgress }) => {
			onProgress(0.5);
			onProgress(0.25);
			return { decline: "check" };
		},
	);
	await start();
	expect(video.play).toHaveBeenCalledOnce();
	expect(container.textContent).toContain("47%");
	expect(container.textContent).not.toContain(
		"This video takes a little longer.",
	);
	await act(async () => {
		video.dispatchEvent(new Event("ended"));
	});
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_completed",
		expect.objectContaining({
			path: "recorder",
			reason: "check",
			cutSeconds: 10,
		}),
	);
});

it("shows the longer estimate without switching to the recorder", async () => {
	const { start, video } = await prepareCut();
	vi.stubGlobal("VideoEncoder", class {});
	const pending = Promise.withResolvers<void>();
	vi.mocked(trimVideo).mockImplementationOnce(
		async (_file, _start, _end, { onProgress }) => {
			await pending.promise;
			onProgress(0.05);
			return { blob: new Blob(["video"]), type: "mp4" };
		},
	);
	await start();
	await act(async () => {
		await vi.advanceTimersByTimeAsync(21000);
	});
	expect(container.textContent).toContain("This video takes a little longer.");
	await act(async () => pending.resolve());
	expect(video.play).not.toHaveBeenCalled();
	expect(button("Download Trimmed Video")).toBeDefined();
});

it("discards a pending cut when choosing a different file", async () => {
	const { start, video } = await prepareCut();
	vi.stubGlobal("VideoEncoder", class {});
	const pending = Promise.withResolvers<void>();
	vi.mocked(trimVideo).mockImplementationOnce(async () => {
		await pending.promise;
		return { decline: "idle" };
	});
	await start();
	await act(async () => button("Choose Different Video")?.click());
	expect(vi.mocked(trimVideo).mock.calls.at(-1)?.[3].signal.aborted).toBe(true);
	await act(async () => pending.resolve());
	expect(video.play).not.toHaveBeenCalled();
	expect(trackEvent).not.toHaveBeenCalledWith(
		"trimming_tool_trim_failed",
		expect.anything(),
	);
	expect(button("Download Trimmed Video")).toBeUndefined();
});

it("offers the Safari retry after switching tabs during a direct cut", async () => {
	safari();
	const { start, video } = await prepareCut();
	vi.stubGlobal("VideoEncoder", class {});
	vi.mocked(trimVideo).mockImplementationOnce(async () => {
		visibility(true);
		visibility(false);
		return { decline: "codec" };
	});
	vi.mocked(video.play).mockRejectedValueOnce(
		new DOMException("denied", "NotAllowedError"),
	);
	await start();
	expect(container.textContent).toContain(
		"Safari needs one more click. Click Trim Video again.",
	);
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_click_needed",
		expect.objectContaining({ wasHidden: true, path: "recorder" }),
	);
});

it("starts the recorder with a second click if Safari asks for one", async () => {
	safari();
	const { start, video } = await prepareCut();
	vi.stubGlobal("VideoEncoder", class {});
	const refuse = new DOMException("browser text", "NotAllowedError");
	vi.mocked(trimVideo).mockResolvedValueOnce({ decline: "codec" });
	vi.mocked(video.play)
		.mockRejectedValueOnce(refuse)
		.mockResolvedValueOnce(undefined);
	await start();
	expect(container.textContent).toContain(
		"Safari needs one more click. Click Trim Video again.",
	);
	expect(container.textContent).not.toContain("browser text");
	expect(container.textContent).not.toContain("Trimming failed");
	expect(button("Trim Video")?.disabled).toBe(false);
	expect(container.textContent).toContain("0:05 to 0:15");
	await start();
	expect(vi.mocked(trimVideo).mock.calls.at(-1)?.[3].signal.aborted).toBe(true);
	expect(video.play).toHaveBeenCalledTimes(2);
	expect(container.textContent).not.toContain("one more click");
	await act(async () => {
		video.dispatchEvent(new Event("ended"));
		vi.advanceTimersByTime(1001);
	});
	expect(button("Download Trimmed Video")).toBeDefined();
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_completed",
		expect.objectContaining({ path: "recorder", reason: "retry" }),
	);
});

it("keeps the recorder available when the cutter does not load", async () => {
	const { start, video } = await prepareCut();
	vi.stubGlobal("VideoEncoder", class {});
	vi.mocked(trimVideo).mockRejectedValueOnce(Error("private input name.mp4"));
	await start();
	expect(container.textContent).not.toContain("private input");
	await act(async () => video.dispatchEvent(new Event("ended")));
	expect(button("Download Trimmed Video")).toBeDefined();
	const event = vi
		.mocked(trackEvent)
		.mock.calls.find(([name]) => name === "trimming_tool_trim_completed");
	expect(event?.[1]).toEqual(
		expect.objectContaining({
			path: "recorder",
			reason: "load",
			cutSeconds: 10,
		}),
	);
	expect(JSON.stringify(event)).not.toContain("private input");
});

it("reports rounded cut times and the output of the direct cut", async () => {
	const { start } = await prepareCut();
	vi.stubGlobal("VideoEncoder", class {});
	const blob = new Blob([new Uint8Array(1_600_000)], { type: "video/mp4" });
	vi.mocked(trimVideo).mockResolvedValueOnce({ blob, type: "mp4" });
	await start();
	expect(container.textContent).toContain("(MP4)");
	expect(trackEvent).toHaveBeenCalledWith("trimming_tool_trim_completed", {
		path: "direct",
		wasHidden: false,
		fileSizeMB: 0,
		outputSizeMB: 2,
		outputType: "mp4",
		cutSeconds: 10,
		elapsedSeconds: expect.any(Number),
	});
});

it("records the clock reason when the preview uses another timeline", async () => {
	const { start, video } = await prepareCut();
	vi.stubGlobal("VideoEncoder", class {});
	vi.mocked(trimVideo).mockResolvedValueOnce({
		decline: "clock",
		clock: "picture",
	});
	await start();
	expect(vi.mocked(trimVideo).mock.calls.at(-1)?.[3].previewDuration).toBe(30);
	expect(container.textContent).not.toContain(
		"This video takes a little longer.",
	);
	await act(async () => video.dispatchEvent(new Event("ended")));
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_completed",
		expect.objectContaining({
			path: "recorder",
			reason: "clock",
			clock: "picture",
			fileSizeMB: 0,
			outputSizeMB: 0,
		}),
	);
});

it("estimates the time for a longer recorder cut before playback", async () => {
	const { start } = await prepareCut("29");
	vi.stubGlobal("VideoEncoder", class {});
	vi.mocked(trimVideo).mockResolvedValueOnce({ decline: "format" });
	await start();
	expect(container.textContent).toContain("This video takes a little longer.");
});

it("reports a short failure code when the recorder takes over", async () => {
	const { start, video } = await prepareCut();
	vi.stubGlobal("VideoEncoder", class {});
	vi.mocked(trimVideo).mockResolvedValueOnce({
		decline: "clock",
		clock: "sound",
	});
	vi.mocked(video.play).mockRejectedValueOnce(
		new DOMException("technical detail", "NotAllowedError"),
	);
	await start();
	const failures = vi
		.mocked(trackEvent)
		.mock.calls.filter(([name]) => name === "trimming_tool_trim_failed");
	expect(failures).toHaveLength(1);
	expect(failures[0]?.[1]).toMatchObject({
		path: "recorder",
		reason: "clock",
		clock: "sound",
		error: "playback",
		fileSizeMB: 0,
	});
	expect(JSON.stringify(failures)).not.toContain("technical detail");
});

it("keeps the recorder for a browser that has not enabled direct cuts", async () => {
	const { start, video } = await prepareCut();
	vi.stubGlobal("VideoEncoder", class {});
	vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Windows");
	await start();
	await act(async () => {
		video.dispatchEvent(new Event("ended"));
	});
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_completed",
		expect.objectContaining({ path: "recorder", reason: "browser" }),
	);
});

it("reports a playback refusal without the browser text", async () => {
	const { video, start } = await prepareCut();
	vi.mocked(video.play).mockRejectedValueOnce(
		new DOMException("private detail", "NotAllowedError"),
	);
	await start();
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_failed",
		expect.objectContaining({ error: "playback" }),
	);
	expect(JSON.stringify(vi.mocked(trackEvent).mock.calls)).not.toContain(
		"private detail",
	);
});

it("reports a missing canvas context", async () => {
	const { start } = await prepareCut();
	vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValueOnce(null);
	await start();
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_failed",
		expect.objectContaining({ error: "canvas" }),
	);
});

it("reports a missing recording format", async () => {
	const { start } = await prepareCut();
	vi.spyOn(FakeRecorder, "isTypeSupported").mockReturnValue(false);
	await start();
	expect(trackEvent).toHaveBeenCalledWith(
		"trimming_tool_trim_failed",
		expect.objectContaining({ error: "format" }),
	);
});
