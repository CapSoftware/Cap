// @vitest-environment jsdom

import { act, type ButtonHTMLAttributes, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { trackEvent } from "@/app/utils/analytics";
import { SpeedController } from "@/components/tools/SpeedController";
import { canRecordAudioOnly, needsAudioTrack } from "@/lib/tool-audio";

vi.mock("@/lib/tool-audio", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/tool-audio")>()),
	startToolAudio: vi.fn(async () => {}),
	needsAudioTrack: vi.fn(async () => false),
	canRecordAudioOnly: vi.fn(async () => false),
}));
vi.mock("@cap/ui", () => ({
	Button: (props: ButtonHTMLAttributes<HTMLButtonElement>) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));

let nextVideo: ReturnType<typeof Promise.withResolvers<HTMLVideoElement>>;
let started: ReturnType<typeof Promise.withResolvers<void>>;
class Recorder {
	requestData() {
		this.emit("flush");
	}
	emit(text: string) {
		this.ondataavailable?.({
			data: new Blob([text], { type: "video/mp4" }),
		} as BlobEvent);
	}
	static instances: Recorder[] = [];
	static isTypeSupported(type: string) {
		return type === "video/webm";
	}
	state = "inactive";
	mimeType = "";
	onstart: (() => void) | null = null;
	ondataavailable: ((event: BlobEvent) => void) | null = null;
	onstop: (() => void) | null = null;
	onerror: ((event: Event) => void) | null = null;
	constructor(
		_stream: MediaStream,
		readonly options: MediaRecorderOptions,
	) {
		Recorder.instances.push(this);
	}
	start() {
		this.state = "recording";
		this.onstart?.();
		started.resolve();
	}
	pause = vi.fn(() => {
		this.state = "paused";
	});
	resume = vi.fn(() => {
		this.state = "recording";
	});
	stop() {
		this.state = "inactive";
		this.ondataavailable?.({
			data: new Blob(["partial"], { type: "video/mp4" }),
		} as BlobEvent);
		this.onstop?.();
	}
}

let root: Root;
let container: HTMLDivElement;
let processingVideo: HTMLVideoElement;
let createdVideos: HTMLVideoElement[];
let revoked: string[];
let exportsMade: Blob[];
let createObjectURL: typeof URL.createObjectURL;
let revokeObjectURL: typeof URL.revokeObjectURL;
let captureStream: PropertyDescriptor | undefined;
let stopTrack: ReturnType<typeof vi.fn>;

beforeEach(() => {
	vi.mocked(needsAudioTrack).mockResolvedValue(false);
	vi.mocked(canRecordAudioOnly).mockResolvedValue(false);
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", false);
	vi.spyOn(document, "hidden", "get").mockReturnValue(false);
	vi.stubGlobal("MediaRecorder", Recorder);
	vi.stubGlobal("requestAnimationFrame", () => 1);
	vi.stubGlobal("cancelAnimationFrame", vi.fn());
	vi.spyOn(console, "log").mockImplementation(() => {});
	vi.spyOn(console, "warn").mockImplementation(() => {});
	vi.spyOn(console, "error").mockImplementation(() => {});
	vi.spyOn(HTMLMediaElement.prototype, "play").mockRejectedValue(
		new Error("Playback blocked"),
	);
	vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
	Recorder.instances = [];
	createdVideos = [];
	revoked = [];
	exportsMade = [];
	stopTrack = vi.fn();
	const nativeCreateElement = document.createElement.bind(document);
	vi.spyOn(document, "createElement").mockImplementation((tag, options) => {
		const element = nativeCreateElement(tag, options);
		if (element instanceof HTMLVideoElement) {
			Object.defineProperties(element, {
				duration: { value: 3, configurable: true },
				videoWidth: { value: 320, configurable: true },
				videoHeight: { value: 180, configurable: true },
			});
			createdVideos.push(element);
			nextVideo?.resolve(element);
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
		value: () => ({
			addTrack: vi.fn(),
			getTracks: () => [{ stop: stopTrack }],
		}),
	});
	createObjectURL = URL.createObjectURL;
	revokeObjectURL = URL.revokeObjectURL;
	let urls = 0;
	URL.createObjectURL = (value) => {
		if (value instanceof Blob && !(value instanceof File))
			exportsMade.push(value);
		return `blob:speed-${++urls}`;
	};
	URL.revokeObjectURL = (url) => revoked.push(url);
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});

afterEach(() => {
	root.unmount();
	container.remove();
	URL.createObjectURL = createObjectURL;
	URL.revokeObjectURL = revokeObjectURL;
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

const selectAndProcess = async () => {
	root.render(createElement(SpeedController));
	await vi.waitFor(() =>
		expect(container.querySelector("input[type=file]")).not.toBeNull(),
	);
	const input = container.querySelector("input[type=file]") as HTMLInputElement;
	Object.defineProperty(input, "files", {
		value: [new File(["video"], "clip.mp4", { type: "video/mp4" })],
	});
	input.dispatchEvent(new Event("change", { bubbles: true }));
	await vi.waitFor(() => expect(container.textContent).toContain("clip.mp4"));
	started = Promise.withResolvers<void>();
	processVideo();
};

const startProcessing = async () => {
	await selectAndProcess();
	processingVideo.dispatchEvent(new Event("canplay"));
	await started.promise;
	nextVideo = Promise.withResolvers<HTMLVideoElement>();
};

const endPlayback = (delay = 500) => {
	vi.useFakeTimers({ toFake: ["setTimeout"] });
	processingVideo.dispatchEvent(new Event("ended"));
	vi.advanceTimersByTime(delay);
	vi.useRealTimers();
};

const processVideo = () => {
	Array.from(container.querySelectorAll("button"))
		.find((button) => button.textContent?.includes("Speed Up Video"))
		?.click();
	processingVideo = createdVideos.findLast((video) =>
		video.src.startsWith("blob:speed-"),
	) as HTMLVideoElement;
};

function nextFailure() {
	const failure = Promise.withResolvers<Record<string, unknown>>();
	vi.mocked(trackEvent).mockImplementation((event, data) => {
		if (event === "speed_controller_action_failed") failure.resolve(data ?? {});
	});
	return failure.promise;
}

it("reports the missing type before creating a recorder", async () => {
	const failure = nextFailure();
	vi.spyOn(Recorder, "isTypeSupported").mockReturnValue(false);
	await selectAndProcess();
	processingVideo.dispatchEvent(new Event("canplay"));
	expect(await failure).toMatchObject({
		stage: "no_type",
		recorderType: "",
		chunkCount: 0,
		hasAudio: false,
		progressPercent: 0,
	});
	expect(Recorder.instances).toHaveLength(0);
});

it("releases the completed export when another file is dropped", async () => {
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	await startProcessing();
	await act(async () => {
		endPlayback();
	});
	expect(container.textContent).toContain("Download 1.5x Video");
	const preview = container.querySelector("video");
	const input = container.querySelector("input[type=file]");
	if (!input || !preview) throw new Error("Missing preview or file input");
	const url = preview.src;
	expect(revoked).not.toContain(url);
	const drop = new Event("drop", { bubbles: true });
	Object.defineProperty(drop, "dataTransfer", {
		value: { files: [new File(["next"], "next.mp4", { type: "video/mp4" })] },
	});
	await act(async () => {
		input.dispatchEvent(drop);
	});
	expect(container.textContent).toContain("next.mp4");
	expect(revoked).toContain(url);
});

it("reports no chunks from the previous export when the next speed has no recorder type", async () => {
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	await startProcessing();
	endPlayback();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Download 1.5x Video"),
	);

	const failure = nextFailure();
	vi.spyOn(Recorder, "isTypeSupported").mockReturnValue(false);
	Array.from(container.querySelectorAll("button"))
		.find((button) => button.textContent?.startsWith("2x "))
		?.click();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Speed Up Video (2x)"),
	);
	processVideo();
	processingVideo.dispatchEvent(new Event("canplay"));
	expect(await failure).toMatchObject({ stage: "no_type", chunkCount: 0 });
	expect(Recorder.instances).toHaveLength(1);
});

it.each([
	[10, 10, 0],
	[10, 15, 50],
	[10, 20, 100],
	[0, 15, 75],
	[20, 20, 0],
	[21, 21, 0],
	[10, 9, 0],
	[10, 21, 100],
])(
	"reports recorder progress from %i to 20 at %i as %i percent",
	async (start, current, percent) => {
		const failure = nextFailure();
		vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
		await selectAndProcess();
		Object.defineProperty(processingVideo, "duration", { value: 20 });
		processingVideo.currentTime = start;
		processingVideo.dispatchEvent(new Event("canplay"));
		await started.promise;
		processingVideo.currentTime = current;
		Recorder.instances[0]?.onerror?.(new Event("error"));
		expect(await failure).toMatchObject({
			stage: "record",
			progressPercent: percent,
		});
		await vi.waitFor(() =>
			expect(container.textContent).toContain("couldn't record the video"),
		);
	},
);

it("counts only nonempty chunks at the time of a recorder error", async () => {
	const failure = nextFailure();
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	await startProcessing();
	const recorder = Recorder.instances[0];
	if (!recorder) throw new Error("Recorder missing");
	processingVideo.currentTime = 2;
	recorder.emit("one");
	recorder.emit("");
	recorder.emit("two");
	recorder.onerror?.(
		new ErrorEvent("error", {
			error: new DOMException("clip.mp4 at blob:private", "EncodingError"),
		}),
	);
	recorder.emit("late");
	recorder.onstop?.();
	const event = await failure;
	expect(event).toMatchObject({
		stage: "record",
		recorderErrorName: "EncodingError",
		recorderType: "video/webm",
		chunkCount: 2,
		hasAudio: false,
		videoWidth: 320,
		videoHeight: 180,
		progressPercent: 66,
	});
	expect(JSON.stringify(event)).not.toContain("clip.mp4");
	expect(JSON.stringify(event)).not.toContain("blob:");
	expect(exportsMade).toHaveLength(0);
	expect(stopTrack).toHaveBeenCalledOnce();
});

it.each(["ended", "flush", "stop"])(
	"identifies a late recorder error at %s without exposing its text",
	async (stage) => {
		const failure = nextFailure();
		vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
		if (stage === "flush")
			vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(
				() => {},
			);
		if (stage === "stop")
			vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(() => {});
		await startProcessing();
		Object.defineProperty(processingVideo, "ended", { value: true });
		processingVideo.currentTime = 3;
		endPlayback(stage === "ended" ? 0 : 500);
		Recorder.instances[0]?.onerror?.(
			new ErrorEvent("error", {
				error: new DOMException("private", "clip.mp4"),
			}),
		);
		const event = await failure;
		expect(event).toMatchObject({
			stage,
			recorderErrorName: "unknown",
			chunkCount: stage === "stop" ? 1 : 0,
			progressPercent: 100,
		});
		expect(JSON.stringify(event)).not.toContain("clip.mp4");
		expect(exportsMade).toHaveLength(0);
	},
);

it("reports a normal stop with no nonempty chunks", async () => {
	const failure = nextFailure();
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(function (
		this: Recorder,
	) {
		this.emit("");
	});
	vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(emptyTail);
	await startProcessing();
	processingVideo.currentTime = 3;
	endPlayback();
	expect(await failure).toMatchObject({
		stage: "no_chunks",
		chunkCount: 0,
		progressPercent: 100,
	});
	expect(exportsMade).toHaveLength(0);
});

it("discards a recording when playback fails and allows a retry", async () => {
	await startProcessing();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Playback blocked"),
	);
	expect(Recorder.instances[0]?.state).toBe("inactive");
	expect(Recorder.instances[0]?.onstop).toBeNull();
	expect(stopTrack).toHaveBeenCalledOnce();
	expect(revoked).toContain("blob:speed-2");
	expect(container.textContent).not.toContain("Download 1.5x Video");
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValueOnce();
	processVideo();
	processingVideo.dispatchEvent(new Event("canplay"));
	await vi.waitFor(() =>
		expect(Recorder.instances[1]?.state).toBe("recording"),
	);
	endPlayback();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Download 1.5x Video"),
	);
});

it.each([
	[
		"loading",
		4,
		"This browser can't open this video's format. Try the latest Chrome or Edge on a computer.",
	],
	[
		"recording",
		3,
		"This browser couldn't read all of this video. Try the latest Chrome or Edge on a computer.",
	],
	["loading", 2, "Error loading video"],
	["recording", 1, "Error loading video"],
] as const)(
	"shows a message while %s for media error %i and keeps the failed event stable",
	async (phase, code, expected) => {
		vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
		if (phase === "recording") await startProcessing();
		else await selectAndProcess();
		vi.mocked(trackEvent).mockClear();
		const message = "decoder ".repeat(20);
		Object.defineProperty(processingVideo, "error", {
			value: { code, message },
		});
		processingVideo.dispatchEvent(new Event("error"));
		await vi.waitFor(() =>
			expect(container.textContent).toContain(`Processing failed: ${expected}`),
		);
		expect(container.textContent).not.toContain("decoder");
		expect(trackEvent).toHaveBeenCalledWith(
			"speed_controller_action_failed",
			expect.objectContaining({
				error: "Error loading video",
				mediaErrorCode: code,
				mediaErrorMessage: message.slice(0, 120),
			}),
		);
	},
);

it("discards a recording when video playback reports an error", async () => {
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	await startProcessing();
	expect(Recorder.instances[0]?.state).toBe("recording");
	processingVideo.dispatchEvent(new Event("error"));
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Error loading video"),
	);
	expect(Recorder.instances[0]?.state).toBe("inactive");
	expect(Recorder.instances[0]?.onstop).toBeNull();
	expect(stopTrack).toHaveBeenCalledOnce();
	expect(revoked).toContain("blob:speed-2");
	expect(container.textContent).not.toContain("Download 1.5x Video");
});

it("keeps the completed recording downloadable after a video error", async () => {
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	await startProcessing();
	endPlayback();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Download 1.5x Video"),
	);
	expect(processingVideo.onerror).toBeNull();
	processingVideo.dispatchEvent(new Event("error"));
	let downloadedName = "";
	const click = vi
		.spyOn(HTMLAnchorElement.prototype, "click")
		.mockImplementation(function (this: HTMLAnchorElement) {
			downloadedName = this.download;
		});
	Array.from(container.querySelectorAll("button"))
		.find((button) => button.textContent?.includes("Download 1.5x Video"))
		?.click();
	expect(click).toHaveBeenCalledOnce();
	expect(downloadedName).toBe("clip_1.5x.mp4");
	expect(container.textContent).toContain("Download 1.5x Video");
});

it("releases the video before a pending track check returns on unmount", async () => {
	const pending = Promise.withResolvers<boolean>();
	const checking = Promise.withResolvers<void>();
	vi.mocked(needsAudioTrack)
		.mockClear()
		.mockImplementationOnce(() => {
			checking.resolve();
			return pending.promise;
		});
	await selectAndProcess();
	processingVideo.dispatchEvent(new Event("canplay"));
	await checking.promise;
	expect(needsAudioTrack).toHaveBeenCalledOnce();
	const src = processingVideo.src;
	const released = Promise.withResolvers<void>();
	const revoke = URL.revokeObjectURL;
	URL.revokeObjectURL = (url) => {
		revoke(url);
		if (url === src) released.resolve();
	};
	const load = vi.spyOn(processingVideo, "load").mockImplementation(() => {});
	root.unmount();
	expect(processingVideo.hasAttribute("src")).toBe(false);
	expect(load).toHaveBeenCalledOnce();
	await released.promise;
	expect(revoked).toContain(src);
	pending.resolve(false);
	await pending.promise;
	expect(Recorder.instances).toHaveLength(0);
});

it("detaches the recorder if startup throws", async () => {
	vi.spyOn(Recorder.prototype, "start").mockImplementationOnce(() => {
		throw new Error("Cannot start recorder");
	});
	await selectAndProcess();
	processingVideo.dispatchEvent(new Event("canplay"));
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Cannot start recorder"),
	);
	expect(Recorder.instances[0]?.ondataavailable).toBeNull();
	expect(Recorder.instances[0]?.onstop).toBeNull();
	expect(stopTrack).toHaveBeenCalledOnce();
});

function emptyTail(this: Recorder) {
	this.state = "inactive";
	this.emit("");
	this.onstop?.();
}

function useSafari() {
	vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
		"Version/27.0 Safari/605.1.15",
	);
}
const startSecondRecording = async () => {
	processingVideo = await nextVideo.promise;
	expect(container.textContent).not.toContain("Download 1.5x Video");
	expect(stopTrack).toHaveBeenCalledOnce();
	expect(Recorder.instances[0]?.ondataavailable).toBeNull();
	started = Promise.withResolvers<void>();
	processingVideo.dispatchEvent(new Event("canplay"));
	await started.promise;
};

const startRetry = async (flush: "empty" | "timeout" = "empty") => {
	useSafari();
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(emptyTail);
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(function (
		this: Recorder,
	) {
		if (flush === "empty") this.emit("");
	});
	await startProcessing();
	Recorder.instances[0]?.emit("first attempt");
	endPlayback(flush === "timeout" ? 1500 : 500);
	await startSecondRecording();
};

const avc = "video/mp4;codecs=avc1.42E01E,mp4a.40.2";

function prepareAvc(...alternatives: string[]) {
	vi.stubGlobal(
		"AudioContext",
		class {
			state = "running";
			createMediaElementSource() {
				return { connect: vi.fn() };
			}
			createMediaStreamDestination() {
				return { stream: { getAudioTracks: () => [{ readyState: "live" }] } };
			}
			close() {
				return Promise.resolve();
			}
		},
	);
	vi.spyOn(Recorder, "isTypeSupported").mockImplementation(
		(type) => type === avc || alternatives.includes(type),
	);
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
}

async function recordAvc(...alternatives: string[]) {
	prepareAvc(...alternatives);
	vi.mocked(needsAudioTrack).mockResolvedValue(true);
	await startProcessing();
}

function failEncoding(recorder: Recorder | undefined) {
	if (!recorder) throw new Error("Recorder missing");
	recorder.onerror?.(
		new ErrorEvent("error", {
			error: new DOMException("private", "EncodingError"),
		}),
	);
}

it.each([
	["video/mp4;codecs=vp9,opus", "video/webm;codecs=vp9,opus"],
	["video/webm;codecs=vp9,opus", "video/webm;codecs=vp8,opus"],
	["video/webm;codecs=vp8,opus", "video/webm;codecs=vp9"],
])(
	"restarts from zero with %s and only exports the new chunks",
	async (...types) => {
		await recordAvc(...types);
		const first = Recorder.instances[0];
		first?.emit("not for download");
		processingVideo.currentTime = 1;
		failEncoding(first);
		await startSecondRecording();
		const second = Recorder.instances[1];
		expect(processingVideo.currentTime).toBe(0);
		expect(second?.options.mimeType).toBe(types[0]);
		expect(trackEvent).not.toHaveBeenCalledWith(
			"speed_controller_action_failed",
			expect.anything(),
		);
		endPlayback();
		expect(exportsMade.map((blob) => blob.size)).toEqual([12]);
		expect(trackEvent).toHaveBeenCalledWith(
			"speed_controller_action_completed",
			expect.objectContaining({ retried: true, recorderType: types[0] }),
		);
	},
);

it("retries silent MP4 when the recorder chose H.264 and keeps the requested type in events", async () => {
	const failure = nextFailure();
	prepareAvc("video/mp4", "video/webm;codecs=vp9");
	await startProcessing();
	const first = Recorder.instances[0];
	if (!first) throw new Error("Recorder missing");
	expect(first.options.mimeType).toBe("video/mp4");
	first.mimeType = "video/mp4; codecs=avc1.42000a";
	first.onstart?.();
	first.mimeType = "";
	failEncoding(first);
	await startSecondRecording();
	expect(Recorder.instances[1]?.options.mimeType).toBe("video/webm;codecs=vp9");
	failEncoding(Recorder.instances[1]);
	expect(await failure).toMatchObject({
		firstRecorderType: "video/mp4",
		firstChunkCount: 0,
		recorderType: "video/webm;codecs=vp9",
		hasAudio: false,
	});
});

it.each(["video/mp4", 'video/mp4; codecs="avc1.42000a"'])(
	"retries a silent MP4 that stops with %s and no data",
	async (mimeType) => {
		prepareAvc("video/mp4", "video/mp4;codecs=vp9");
		vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(
			() => {},
		);
		vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(emptyTail);
		await startProcessing();
		const first = Recorder.instances[0];
		if (!first) throw new Error("Recorder missing");
		expect(first.options.mimeType).toBe("video/mp4");
		first.mimeType = mimeType;
		endPlayback(1500);
		await startSecondRecording();
		expect(Recorder.instances[1]?.options.mimeType).toBe(
			"video/mp4;codecs=vp9",
		);
		endPlayback();
		expect(exportsMade).toHaveLength(1);
	},
);

it("does not retry a bare MP4 recorder error without a known codec", async () => {
	const failure = nextFailure();
	prepareAvc("video/mp4", "video/mp4;codecs=vp9");
	await startProcessing();
	failEncoding(Recorder.instances[0]);
	expect(await failure).toMatchObject({ retried: false, wasHidden: false });
	expect(Recorder.instances).toHaveLength(1);
});

it("does not retry an empty MP4 when the recorder reported VP9", async () => {
	const failure = nextFailure();
	prepareAvc("video/mp4", "video/webm;codecs=vp8");
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(() => {});
	vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(emptyTail);
	await startProcessing();
	const first = Recorder.instances[0];
	if (!first) throw new Error("Recorder missing");
	first.mimeType = "video/mp4;codecs=vp9";
	first.onstart?.();
	endPlayback(1500);
	expect(await failure).toMatchObject({ retried: false, stage: "no_chunks" });
	expect(Recorder.instances).toHaveLength(1);
});

it("does not retry a silent MP4 when the browser chose VP9", async () => {
	const failure = nextFailure();
	prepareAvc("video/mp4", "video/mp4;codecs=vp9");
	await startProcessing();
	const first = Recorder.instances[0];
	if (!first) throw new Error("Recorder missing");
	first.mimeType = "video/mp4;codecs=vp9";
	first.onstart?.();
	failEncoding(first);
	expect(await failure).toMatchObject({
		retried: false,
		recorderType: "video/mp4",
	});
	expect(Recorder.instances).toHaveLength(1);
});

it("uses the reported codec before an explicit AVC request", async () => {
	const failure = nextFailure();
	await recordAvc("video/webm;codecs=vp9,opus");
	const first = Recorder.instances[0];
	if (!first) throw new Error("Recorder missing");
	first.mimeType = "video/mp4;codecs=vp9,opus";
	failEncoding(first);
	expect(await failure).toMatchObject({ retried: false, recorderType: avc });
	expect(Recorder.instances).toHaveLength(1);
});

it.each([
	["NotAllowedError", false],
	["AbortError", false],
	["NotAllowedError", true],
	["AbortError", true],
] as const)(
	"reports the recording failure if retry playback rejects with %s (tab was hidden: %s)",
	async (name, wasHidden) => {
		await recordAvc("video/webm;codecs=vp9,opus");
		if (wasHidden) {
			const hidden = vi.spyOn(document, "hidden", "get");
			for (const value of [true, false]) {
				hidden.mockReturnValue(value);
				document.dispatchEvent(new Event("visibilitychange"));
			}
		}
		const message = "Private browser message";
		vi.mocked(HTMLMediaElement.prototype.play).mockRejectedValueOnce(
			new DOMException(message, name),
		);
		await act(async () => {
			failEncoding(Recorder.instances[0]);
			await startSecondRecording();
		});
		expect(container.textContent).toContain("couldn't record the video");
		expect(container.textContent).not.toContain(message);
		const failures = vi
			.mocked(trackEvent)
			.mock.calls.filter(
				([event]) => event === "speed_controller_action_failed",
			);
		expect(failures).toHaveLength(1);
		expect(failures[0]?.[1]).toMatchObject({
			stage: "record",
			recorderErrorName: "EncodingError",
			firstRecorderType: avc,
			recorderType: "video/webm;codecs=vp9,opus",
			retried: true,
			retryErrorName: name,
			wasHidden,
		});
		expect(JSON.stringify(failures)).not.toContain(message);
		expect(exportsMade).toHaveLength(0);
	},
);

it("keeps the audio message when the second attempt cannot capture sound", async () => {
	const failure = nextFailure();
	await recordAvc("video/webm;codecs=vp9,opus");
	vi.spyOn(
		AudioContext.prototype,
		"createMediaElementSource",
	).mockImplementationOnce(() => {
		throw new DOMException("Cannot capture", "NotAllowedError");
	});
	await act(async () => {
		failEncoding(Recorder.instances[0]);
		(await nextVideo.promise).dispatchEvent(new Event("canplay"));
	});
	expect(container.textContent).toContain("Could not record the audio");
	expect(await failure).toMatchObject({
		retried: true,
		error: "Could not record the audio. Try a different browser.",
	});
	expect(exportsMade).toHaveLength(0);
});

it("reports both recorder failures once and never exports partial data", async () => {
	const failure = nextFailure();
	await recordAvc("video/mp4;codecs=vp9,opus", "video/webm;codecs=vp8,opus");
	const first = Recorder.instances[0];
	first?.emit("partial");
	processingVideo.currentTime = 2;
	failEncoding(first);
	await startSecondRecording();
	failEncoding(Recorder.instances[1]);
	const event = await failure;
	expect(event).toMatchObject({
		retried: true,
		firstStage: "record",
		firstRecorderType: avc,
		firstRecorderErrorName: "EncodingError",
		firstChunkCount: 1,
		firstProgressPercent: 66,
		stage: "record",
		recorderType: "video/mp4;codecs=vp9,opus",
		recorderErrorName: "EncodingError",
		chunkCount: 0,
		progressPercent: 0,
	});
	expect(JSON.stringify(event)).not.toContain("private");
	expect(Recorder.instances).toHaveLength(2);
	expect(exportsMade).toHaveLength(0);
	expect(stopTrack).toHaveBeenCalledTimes(2);
});

it("retries a stop with no data using the other codec", async () => {
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(() => {});
	vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(emptyTail);
	await recordAvc("video/webm;codecs=vp9,opus");
	endPlayback(1500);
	await startSecondRecording();
	expect(Recorder.instances[1]?.options.mimeType).toBe(
		"video/webm;codecs=vp9,opus",
	);
	endPlayback();
	expect(exportsMade).toHaveLength(1);
});

it("keeps the first failure when there is no supported replacement with sound", async () => {
	const failure = nextFailure();
	await recordAvc("video/webm;codecs=vp9");
	failEncoding(Recorder.instances[0]);
	expect(await failure).toMatchObject({
		retried: false,
		stage: "record",
		recorderType: avc,
	});
	expect(Recorder.instances).toHaveLength(1);
	expect(exportsMade).toHaveLength(0);
});

it("retries after returning to the tab and keeps the input URL until the retry ends", async () => {
	const failure = nextFailure();
	await recordAvc("video/webm;codecs=vp9,opus");
	const src = processingVideo.src;
	const hidden = vi.spyOn(document, "hidden", "get");
	for (const value of [true, false]) {
		hidden.mockReturnValue(value);
		document.dispatchEvent(new Event("visibilitychange"));
	}
	failEncoding(Recorder.instances[0]);
	const second = await nextVideo.promise;
	expect(second.src).toBe(src);
	expect(revoked).not.toContain(src);
	Object.defineProperty(second, "error", { value: { code: 4 } });
	second.dispatchEvent(new Event("error"));
	expect(await failure).toMatchObject({
		retried: true,
		wasHidden: true,
		firstRecorderErrorName: "EncodingError",
		mediaErrorCode: 4,
	});
	expect(revoked).toContain(src);
	expect(Recorder.instances).toHaveLength(1);
});

it("does not retry an H.264 error while the tab is hidden", async () => {
	const failure = nextFailure();
	await recordAvc("video/webm;codecs=vp9,opus");
	vi.spyOn(document, "hidden", "get").mockReturnValue(true);
	document.dispatchEvent(new Event("visibilitychange"));
	failEncoding(Recorder.instances[0]);
	expect(await failure).toMatchObject({
		retried: false,
		wasHidden: true,
		stage: "record",
	});
	expect(Recorder.instances).toHaveLength(1);
});

it("reports a previous hide on a playback error without retrying", async () => {
	const failure = nextFailure();
	await recordAvc("video/webm;codecs=vp9,opus");
	const hidden = vi.spyOn(document, "hidden", "get");
	hidden.mockReturnValue(true);
	document.dispatchEvent(new Event("visibilitychange"));
	hidden.mockReturnValue(false);
	document.dispatchEvent(new Event("visibilitychange"));
	processingVideo.dispatchEvent(new Event("error"));
	expect(await failure).toMatchObject({
		retried: false,
		wasHidden: true,
		error: "Error loading video",
	});
	expect(Recorder.instances).toHaveLength(1);
});

async function openWithoutPicture() {
	await selectAndProcess();
	Object.defineProperties(processingVideo, {
		videoWidth: { value: 0 },
		videoHeight: { value: 0 },
	});
	processingVideo.dispatchEvent(new Event("canplay"));
}

it("keeps sound-only MP4s working without a picture", async () => {
	prepareAvc();
	vi.mocked(canRecordAudioOnly).mockResolvedValueOnce(true);
	await openWithoutPicture();
	await started.promise;
	endPlayback();
	expect(exportsMade).toHaveLength(1);
});

it("refuses missing pictures before it records", async () => {
	const failure = nextFailure();
	await openWithoutPicture();
	expect(await failure).toMatchObject({
		stage: "no_picture",
		error: "Error loading video",
		retried: false,
	});
	expect(Recorder.instances).toHaveLength(0);
});

it("keeps a complete Safari flush when stop adds no more bytes", async () => {
	useSafari();
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(emptyTail);
	await startProcessing();
	Recorder.instances[0]?.emit("recorded");
	endPlayback();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Download 1.5x Video"),
	);
	expect(Recorder.instances).toHaveLength(1);
	expect(exportsMade.map((blob) => blob.size)).toEqual([13]);
});
it("keeps Safari bytes arriving after an empty flush and before the final empty event", async () => {
	useSafari();
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(function (
		this: Recorder,
	) {
		this.emit("");
	});
	vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(function (
		this: Recorder,
	) {
		this.emit("queued video");
		emptyTail.call(this);
	});
	await startProcessing();
	Recorder.instances[0]?.emit("recorded");
	endPlayback();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Download 1.5x Video"),
	);
	expect(Recorder.instances).toHaveLength(1);
	expect(exportsMade.map((blob) => blob.size)).toEqual([20]);
});
it.each(["empty", "timeout"] as const)(
	"retries once when the flush result is %s and stop is empty",
	async (flush) => {
		await startRetry(flush);
		endPlayback();
		await vi.waitFor(() =>
			expect(container.textContent).toContain("Download 1.5x Video"),
		);
		expect(Recorder.instances).toHaveLength(2);
		expect(exportsMade.map((blob) => blob.size)).toEqual([12]);
		expect(stopTrack).toHaveBeenCalledTimes(2);
	},
);

it("rejects a visible Safari retry with an empty tail after the first attempt was hidden", async () => {
	useSafari();
	const failure = nextFailure();
	prepareAvc("video/webm;codecs=vp9,opus");
	vi.mocked(needsAudioTrack).mockResolvedValue(true);
	await selectAndProcess();
	const hidden = vi.spyOn(document, "hidden", "get");
	for (const value of [true, false]) {
		hidden.mockReturnValue(value);
		document.dispatchEvent(new Event("visibilitychange"));
	}
	processingVideo.dispatchEvent(new Event("canplay"));
	await started.promise;
	nextVideo = Promise.withResolvers<HTMLVideoElement>();
	failEncoding(Recorder.instances[0]);
	await startSecondRecording();
	Recorder.instances[1]?.emit("retry");
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(function (
		this: Recorder,
	) {
		this.emit("");
	});
	vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(emptyTail);
	endPlayback();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("couldn't record the video"),
	);
	expect(await failure).toMatchObject({
		stage: "empty_tail",
		retried: true,
		wasHidden: true,
	});
	expect(
		vi
			.mocked(trackEvent)
			.mock.calls.filter(
				([event]) => event === "speed_controller_action_failed",
			),
	).toHaveLength(1);
	expect(Recorder.instances).toHaveLength(2);
	expect(exportsMade).toHaveLength(0);
});

it("fails normally after a second empty final piece", async () => {
	const failure = nextFailure();
	await startRetry();
	expect(trackEvent).not.toHaveBeenCalledWith(
		"speed_controller_action_failed",
		expect.anything(),
	);
	vi.mocked(Recorder.prototype.requestData).mockImplementationOnce(function (
		this: Recorder,
	) {
		this.emit("");
	});
	vi.mocked(Recorder.prototype.stop).mockImplementationOnce(emptyTail);
	endPlayback();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("couldn't record the video"),
	);
	expect(await failure).toMatchObject({ stage: "empty_tail", chunkCount: 0 });
	expect(Recorder.instances).toHaveLength(2);
	expect(stopTrack).toHaveBeenCalledTimes(2);
	expect(exportsMade).toHaveLength(0);
	expect(container.textContent).not.toContain("Download 1.5x Video");
});

it("releases a second recording when the page closes", async () => {
	await startRetry();
	await act(async () => root.unmount());
	expect(container.textContent).toBe("");
	expect(vi.mocked(trackEvent).mock.calls.map(([name]) => name)).not.toContain(
		"speed_controller_action_failed",
	);
	expect(Recorder.instances[1]?.state).toBe("inactive");
	expect(Recorder.instances[1]?.onstop).toBeNull();
	expect(stopTrack).toHaveBeenCalledTimes(2);
	expect(exportsMade).toHaveLength(0);
});

it("keeps the first recording outside Safari when stop returns no more bytes", async () => {
	vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
		"Chrome/159.0 Safari/537.36",
	);
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(emptyTail);
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(function (
		this: Recorder,
	) {
		this.emit("");
	});
	await startProcessing();
	Recorder.instances[0]?.emit("recorded");
	endPlayback();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Download 1.5x Video"),
	);
	expect(Recorder.instances).toHaveLength(1);
	expect(exportsMade[0]?.size).toBe(8);
});

it("accepts an empty requestData event before a good stop", async () => {
	useSafari();
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(function (
		this: Recorder,
	) {
		this.emit("");
	});
	await startProcessing();
	endPlayback();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Download 1.5x Video"),
	);
	expect(Recorder.instances).toHaveLength(1);
	expect(exportsMade[0]?.size).toBe(7);
});

it("draws after the last frame until the requested data arrives", async () => {
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	const frames = new Map<number, FrameRequestCallback>();
	let next = 0;
	vi.stubGlobal("requestAnimationFrame", (draw: FrameRequestCallback) => {
		frames.set(++next, draw);
		return next;
	});
	vi.stubGlobal("cancelAnimationFrame", (id: number) => frames.delete(id));
	const drawImage = vi.fn();
	vi.mocked(HTMLCanvasElement.prototype.getContext).mockReturnValue({
		drawImage,
	} as unknown as CanvasRenderingContext2D);
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(() => {});
	await startProcessing();
	Object.defineProperty(processingVideo, "readyState", { value: 2 });
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	processingVideo.dispatchEvent(new Event("ended"));
	vi.advanceTimersByTime(500);
	const first = Recorder.instances[0];
	expect(first?.state).toBe("recording");
	expect(drawImage).toHaveBeenCalledOnce();
	frames.get(next)?.(0);
	expect(drawImage).toHaveBeenCalledTimes(2);
	first?.emit("requested");
	expect(first?.state).toBe("inactive");
	expect(frames.has(next)).toBe(false);
	expect(exportsMade[0]?.size).toBe(16);
});

it("stops after one second even when hidden with no frames or flush event", async () => {
	useSafari();
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(() => {});
	vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(emptyTail);
	await startProcessing();
	const first = Recorder.instances[0];
	first?.emit("kept");
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	Object.defineProperty(processingVideo, "ended", { value: true });
	switchTab(true);
	processingVideo.dispatchEvent(new Event("ended"));
	vi.advanceTimersByTime(1499);
	expect(first?.state).toBe("recording");
	vi.advanceTimersByTime(1);
	expect(first?.state).toBe("inactive");
	vi.useRealTimers();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Download 1.5x Video"),
	);
	expect(Recorder.instances).toHaveLength(1);
	expect(exportsMade[0]?.size).toBe(4);
});

it("retries a visible Safari recording with an empty tail after returning to the tab", async () => {
	useSafari();
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(function (
		this: Recorder,
	) {
		this.emit("");
	});
	vi.spyOn(Recorder.prototype, "stop").mockImplementationOnce(emptyTail);
	const first = await startVisible();
	first?.emit("before hiding");
	switchTab(true);
	switchTab(false);
	await vi.waitFor(() => expect(first?.state).toBe("recording"));
	endPlayback();
	await startSecondRecording();
	endPlayback();
	await vi.waitFor(() =>
		expect(container.textContent).toContain("Download 1.5x Video"),
	);
	expect(Recorder.instances).toHaveLength(2);
	expect(Recorder.instances[1]?.options.mimeType).toBe(first?.options.mimeType);
	expect(exportsMade.map((blob) => blob.size)).toEqual([12]);
});

it("cancels a pending chunk flush before the timer can stop it again", async () => {
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(() => {});
	const stop = vi.spyOn(Recorder.prototype, "stop");
	await startProcessing();
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	processingVideo.dispatchEvent(new Event("ended"));
	vi.advanceTimersByTime(500);
	root.unmount();
	vi.advanceTimersByTime(3000);
	expect(stop).toHaveBeenCalledOnce();
	expect(stopTrack).toHaveBeenCalledOnce();
	expect(exportsMade).toHaveLength(0);
});

function switchTab(hidden: boolean) {
	vi.spyOn(document, "hidden", "get").mockReturnValue(hidden);
	document.dispatchEvent(new Event("visibilitychange"));
}

async function startVisible() {
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	await startProcessing();
	return Recorder.instances[0];
}

it("pauses the source and recorder and only counts visible time", async () => {
	const recorder = await startVisible();
	vi.useFakeTimers();
	switchTab(true);
	expect(container.textContent).toContain(
		"Keep this tab open until it's done.",
	);
	expect(recorder?.state).toBe("paused");
	expect(processingVideo.pause).toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(60_000);
	expect(exportsMade).toHaveLength(0);
	switchTab(false);
	await vi.advanceTimersByTimeAsync(0);
	expect(recorder?.state).toBe("recording");
	expect(processingVideo.play).toHaveBeenCalledTimes(2);

	await vi.advanceTimersByTimeAsync(2000);
	expect(recorder?.state).toBe("recording");
	vi.useRealTimers();
	await act(async () => endPlayback());
	expect(container.textContent).toContain("Download 1.5x Video");
	expect(trackEvent).toHaveBeenCalledWith(
		"speed_controller_action_completed",
		expect.objectContaining({ wasHidden: true, retried: false }),
	);
});

it("does not start playback if the tab was hidden before the first frame", async () => {
	await selectAndProcess();
	switchTab(true);
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	await act(async () => {
		processingVideo.dispatchEvent(new Event("canplay"));
	});
	expect(Recorder.instances).toHaveLength(1);
	expect(Recorder.instances[0]?.state).toBe("inactive");
	expect(processingVideo.play).not.toHaveBeenCalled();
	await act(async () => switchTab(false));
	await started.promise;
	expect(Recorder.instances[0]?.state).toBe("recording");
	expect(processingVideo.play).toHaveBeenCalledOnce();
});

it("starts cleanly after hiding twice before the recorder sends start", async () => {
	vi.spyOn(Recorder.prototype, "start").mockImplementation(function (
		this: Recorder,
	) {
		this.state = "recording";
		started.resolve();
	});
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	await startProcessing();
	for (const index of [0, 1]) {
		const starting = Recorder.instances[index];
		processingVideo.currentTime = 0.02;
		switchTab(true);
		expect(starting?.pause).not.toHaveBeenCalled();
		expect(starting?.state).toBe("inactive");
		expect(processingVideo.currentTime).toBe(0);
		expect(exportsMade).toHaveLength(0);
		started = Promise.withResolvers<void>();
		switchTab(false);
		await started.promise;
		expect(Recorder.instances[index + 1]?.state).toBe("recording");
	}
	Recorder.instances[2]?.onstart?.();
	await act(async () => endPlayback());
	expect(exportsMade).toHaveLength(1);
	expect(trackEvent).toHaveBeenCalledWith(
		"speed_controller_action_completed",
		expect.objectContaining({ wasHidden: true, retried: false }),
	);
});

it("resumes recording before playback can advance on return", async () => {
	const recorder = await startVisible();
	switchTab(true);
	const playing = Promise.withResolvers<void>();
	vi.mocked(processingVideo.play)
		.mockClear()
		.mockReturnValueOnce(playing.promise);
	switchTab(false);
	expect(recorder?.state).toBe("recording");
	expect(recorder?.resume).toHaveBeenCalledBefore(
		vi.mocked(processingVideo.play),
	);
	playing.resolve();
});

it("ignores a late play promise after switching away again", async () => {
	const recorder = await startVisible();
	const pending = Promise.withResolvers<void>();
	void pending.promise.catch(() => {});
	switchTab(true);
	vi.mocked(processingVideo.play).mockReturnValueOnce(pending.promise);
	switchTab(false);
	switchTab(true);
	pending.reject(new DOMException("interrupted", "AbortError"));
	await Promise.resolve();
	expect(recorder?.state).toBe("paused");
	await act(async () => switchTab(false));
	expect(recorder?.state).toBe("recording");
	expect(recorder?.resume).toHaveBeenCalledTimes(2);
});

it.each(["blocked", "timed out", "missing recorder"] as const)(
	"discards a partial recording when resuming is %s",
	async (reason) => {
		const failure = nextFailure();
		const recorder = await startVisible();
		recorder?.emit("partial");
		switchTab(true);
		if (reason === "blocked")
			vi.mocked(processingVideo.play).mockRejectedValueOnce(
				new DOMException("private", "NotAllowedError"),
			);
		if (reason === "missing recorder")
			recorder?.resume.mockImplementationOnce(() => {
				throw new Error("private");
			});
		if (reason === "timed out") {
			vi.mocked(processingVideo.play).mockReturnValueOnce(
				new Promise(() => {}),
			);
			vi.useFakeTimers();
		}
		await act(async () => {
			switchTab(false);
			if (reason === "timed out") await vi.advanceTimersByTimeAsync(4000);
		});
		vi.useRealTimers();
		expect(container.textContent).toContain(
			"Keep this tab visible and try again.",
		);
		expect(await failure).toMatchObject({
			stage: "resume",
			wasHidden: true,
			retried: false,
		});
		expect(
			vi
				.mocked(trackEvent)
				.mock.calls.filter(
					([name]) => name === "speed_controller_action_failed",
				),
		).toHaveLength(1);
		expect(exportsMade).toHaveLength(0);
		expect(recorder?.state).toBe("inactive");
		expect(stopTrack).toHaveBeenCalledOnce();
	},
);

it("stops a paused recording on unmount and never resumes it", async () => {
	const recorder = await startVisible();
	switchTab(true);
	expect(recorder?.state).toBe("paused");
	await act(async () => root.unmount());
	switchTab(false);
	expect(recorder?.state).toBe("inactive");
	expect(recorder?.resume).not.toHaveBeenCalled();
	expect(stopTrack).toHaveBeenCalledOnce();
	expect(exportsMade).toHaveLength(0);
	expect(trackEvent).not.toHaveBeenCalledWith(
		"speed_controller_action_failed",
		expect.anything(),
	);
});

it("pauses the second recording and keeps a single retry", async () => {
	await recordAvc("video/webm;codecs=vp9,opus");
	failEncoding(Recorder.instances[0]);
	await startSecondRecording();
	const recorder = Recorder.instances[1];
	switchTab(true);
	expect(recorder?.state).toBe("paused");
	await act(async () => switchTab(false));
	expect(recorder?.state).toBe("recording");
	await act(async () => endPlayback());
	expect(container.textContent).toContain("Download 1.5x Video");
	expect(trackEvent).toHaveBeenCalledWith(
		"speed_controller_action_completed",
		expect.objectContaining({ wasHidden: true, retried: true }),
	);
	expect(Recorder.instances).toHaveLength(2);
});

it.each(["ended event", "no ended event"])(
	"finishes a paused recording with %s without replaying the source",
	async (mode) => {
		const recorder = await startVisible();
		vi.useFakeTimers();
		switchTab(true);
		Object.defineProperty(processingVideo, "ended", { value: true });
		if (mode === "ended event") {
			processingVideo.dispatchEvent(new Event("ended"));
			await vi.advanceTimersByTimeAsync(500);
		}
		switchTab(false);
		await vi.advanceTimersByTimeAsync(1500);
		expect(processingVideo.play).toHaveBeenCalledOnce();
		expect(recorder?.resume).toHaveBeenCalledOnce();
		expect(recorder?.state).toBe("inactive");
		expect(exportsMade).toHaveLength(1);
		expect(trackEvent).toHaveBeenCalledWith(
			"speed_controller_action_completed",
			expect.objectContaining({ wasHidden: true }),
		);
	},
);

it("reports a resume error if the paused recorder cannot flush the last frame", async () => {
	const failure = nextFailure();
	const recorder = await startVisible();
	switchTab(true);
	recorder?.resume.mockImplementationOnce(() => {
		throw new Error("cannot resume");
	});
	Object.defineProperty(processingVideo, "ended", { value: true });
	vi.useFakeTimers();
	switchTab(false);
	await vi.advanceTimersByTimeAsync(500);
	expect(await failure).toMatchObject({ stage: "resume", wasHidden: true });
	expect(recorder?.state).toBe("inactive");
	expect(exportsMade).toHaveLength(0);
});

it("keeps the full playback timer when hidden between recorder start and play", async () => {
	await selectAndProcess();
	switchTab(true);
	await act(async () => {
		processingVideo.dispatchEvent(new Event("canplay"));
	});
	expect(Recorder.instances[0]?.state).toBe("inactive");
	const pending = Promise.withResolvers<void>();
	vi.mocked(processingVideo.play)
		.mockReturnValueOnce(pending.promise)
		.mockResolvedValue();
	vi.useFakeTimers();
	switchTab(false);
	await started.promise;
	const recorder = Recorder.instances[0];
	expect(recorder?.state).toBe("recording");
	switchTab(true);
	pending.resolve();
	await vi.advanceTimersByTimeAsync(8000);
	expect(recorder?.state).toBe("paused");
	switchTab(false);
	await vi.advanceTimersByTimeAsync(0);
	await vi.advanceTimersByTimeAsync(6999);
	expect(recorder?.state).toBe("recording");
	expect(exportsMade).toHaveLength(0);
	await vi.advanceTimersByTimeAsync(1);
	expect(exportsMade).toHaveLength(1);
});

it("keeps the original end delay and flush timeout across tab switches", async () => {
	const recorder = await startVisible();
	vi.useFakeTimers();
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(() => {});
	Object.defineProperty(processingVideo, "ended", { value: true });
	processingVideo.dispatchEvent(new Event("ended"));
	for (const delay of [499, 1000]) {
		switchTab(true);
		switchTab(false);
		await vi.advanceTimersByTimeAsync(delay);
		expect(recorder?.state).toBe("recording");
	}
	expect(processingVideo.play).toHaveBeenCalledOnce();
	await vi.advanceTimersByTimeAsync(1);
	expect(exportsMade).toHaveLength(1);
});

it("leaves flushing alone after the source ends", async () => {
	const recorder = await startVisible();
	vi.useFakeTimers();
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(() => {});
	processingVideo.dispatchEvent(new Event("ended"));
	await vi.advanceTimersByTimeAsync(500);
	switchTab(true);
	await vi.advanceTimersByTimeAsync(1000);
	expect(recorder?.pause).not.toHaveBeenCalled();
	expect(recorder?.state).toBe("inactive");
	expect(trackEvent).toHaveBeenCalledWith(
		"speed_controller_action_completed",
		expect.objectContaining({ wasHidden: true }),
	);
});

it("never hands out an interrupted Safari export with repeated sound", async () => {
	useSafari();
	const failure = nextFailure();
	await recordAvc();
	const recorder = Recorder.instances[0];
	processingVideo.currentTime = 1;
	recorder?.emit("partial");
	switchTab(true);
	expect(recorder?.state).toBe("inactive");
	await act(async () => switchTab(false));
	expect(container.textContent).toContain(
		"The video stopped because you left this tab. Keep it open and try again.",
	);
	expect(await failure).toMatchObject({
		stage: "hidden",
		wasHidden: true,
		retried: false,
	});
	expect(Recorder.instances).toHaveLength(1);
	expect(exportsMade).toHaveLength(0);
});

it("lets a silent Safari export continue when the tab comes back", async () => {
	useSafari();
	const recorder = await startVisible();
	processingVideo.currentTime = 1;
	switchTab(true);
	await act(async () => switchTab(false));
	expect(recorder?.resume).toHaveBeenCalledOnce();
});

it("stops the audio retry immediately on Safari without trying another type", async () => {
	useSafari();
	const failure = nextFailure();
	await recordAvc("video/webm;codecs=vp9,opus");
	failEncoding(Recorder.instances[0]);
	await startSecondRecording();
	switchTab(true);
	expect(Recorder.instances[1]?.state).toBe("inactive");
	expect(await failure).toMatchObject({
		stage: "hidden",
		retried: true,
		wasHidden: true,
	});
	expect(Recorder.instances).toHaveLength(2);
	expect(exportsMade).toHaveLength(0);
});

it("finishes a Safari recording with sound if only its final flush is hidden", async () => {
	useSafari();
	await recordAvc();
	vi.useFakeTimers();
	vi.spyOn(Recorder.prototype, "requestData").mockImplementationOnce(() => {});
	processingVideo.dispatchEvent(new Event("ended"));
	await vi.advanceTimersByTimeAsync(500);
	switchTab(true);
	await vi.advanceTimersByTimeAsync(1000);
	expect(exportsMade).toHaveLength(1);
	expect(trackEvent).toHaveBeenCalledWith(
		"speed_controller_action_completed",
		expect.objectContaining({ wasHidden: true }),
	);
});

async function playFrames(duration: number) {
	const frames: FrameRequestCallback[] = [];
	const drawing = Promise.withResolvers<void>();
	vi.stubGlobal("requestAnimationFrame", (frame: FrameRequestCallback) => {
		drawing.resolve();
		return frames.push(frame);
	});
	vi.mocked(HTMLMediaElement.prototype.play).mockResolvedValue();
	const flush = vi.spyOn(Recorder.prototype, "requestData");
	await selectAndProcess();
	const video = processingVideo;
	Object.defineProperties(video, {
		duration: { value: duration },
		currentTime: { value: 0, writable: true },
		readyState: { value: 4 },
	});
	video.dispatchEvent(new Event("canplay"));
	await drawing.promise;
	return (step: number, count: number) => {
		for (let index = 0; index < count && !flush.mock.calls.length; index++) {
			video.currentTime = Math.min(duration, video.currentTime + step);
			for (const frame of frames.splice(0)) frame(0);
		}
		return { time: video.currentTime, finished: flush.mock.calls.length > 0 };
	};
}

it.each([
	[60, 90],
	[120, 45],
])(
	"records a long video to its end at %i frames per second",
	async (rate, minutes) => {
		const duration = minutes * 60;
		const step = 1.5 / rate;
		const play = await playFrames(duration);
		expect(play(step, Math.floor(duration / step) - 1)).toEqual({
			time: expect.closeTo(duration, 0),
			finished: false,
		});
		await act(async () => root.unmount());
	},
);

it.each([
	["near the end", 59, 181],
	["earlier", 30, 301],
])("finishes when the video stands still %s", async (_place, time, limit) => {
	const play = await playFrames(60);
	play(time, 1);
	expect(play(0, limit - 1)).toEqual({ time, finished: false });
	expect(play(0, 1)).toEqual({ time, finished: true });
});
