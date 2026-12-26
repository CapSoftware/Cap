// @vitest-environment jsdom

import {
	act,
	type ComponentProps,
	createElement,
	type PropsWithChildren,
} from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { MediaFormatConverter } from "@/components/tools/MediaFormatConverter";

vi.mock("@cap/ui", () => ({
	Button: (props: ComponentProps<"button">) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("next/link", () => ({
	default: ({ children }: PropsWithChildren) => children,
}));
vi.mock("next/navigation", () => ({
	usePathname: () => "/tools/convert/mp4-to-gif",
	useRouter: () => ({ push: vi.fn() }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));
vi.mock("@remotion/media-parser", () => ({
	parseMedia: async () => ({
		durationInSeconds: 1,
		dimensions: { width: 160, height: 90 },
		videoCodec: "h265",
	}),
	mediaParserController: () => ({ abort: vi.fn() }),
	hasBeenAborted: () => false,
}));
const encoder = { fail: false, frames: 0, crash: false, terminated: vi.fn() };
class TestWorker {
	onmessage?: (event: MessageEvent) => void;
	onerror?: () => void;
	terminate = encoder.terminated;
	constructor() {
		if (encoder.fail) throw new Error("Encoder unavailable");
	}
	postMessage({ index }: { index: number }) {
		encoder.frames++;
		queueMicrotask(() => {
			if (encoder.crash) this.onerror?.();
			else
				this.onmessage?.(
					new MessageEvent("message", {
						data: { index, data: [new Uint8Array([1])], cursor: 1 },
					}),
				);
		});
	}
}

let root: Root;
let container: HTMLDivElement;
let srcEvent: "loadedmetadata" | "error";
let seekEvent: "seeked" | "error";
let sourceThrows: boolean;
let videos: HTMLMediaElement[];
const drawImage = vi.fn();

beforeEach(async () => {
	encoder.fail = false;
	encoder.terminated.mockClear();
	encoder.crash = false;
	vi.stubGlobal("Worker", TestWorker);
	encoder.frames = 0;
	srcEvent = "loadedmetadata";
	seekEvent = "seeked";
	sourceThrows = false;
	videos = [];
	drawImage.mockReset();
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal("MediaRecorder", { isTypeSupported: () => true });
	vi.stubGlobal(
		"URL",
		class extends URL {
			static createObjectURL = vi.fn((blob: Blob) =>
				blob.type === "image/gif" ? "blob:output" : "blob:input",
			);
			static revokeObjectURL = vi.fn();
		},
	);
	vi.spyOn(console, "log").mockImplementation(() => {});
	vi.spyOn(console, "error").mockImplementation(() => {});
	vi.spyOn(HTMLMediaElement.prototype, "duration", "get").mockReturnValue(1);
	vi.spyOn(HTMLMediaElement.prototype, "src", "set").mockImplementation(
		function (this: HTMLMediaElement, value: string) {
			videos.push(this);
			if (sourceThrows) throw new Error("Video source unavailable");
			this.setAttribute("src", value);
			const event = srcEvent;
			queueMicrotask(() => {
				this.dispatchEvent(new Event(event));
				if (event === "loadedmetadata") {
					queueMicrotask(() => {
						if (!this.hasAttribute("src")) return;
						Object.defineProperty(this, "readyState", {
							configurable: true,
							value: 2,
						});
						this.dispatchEvent(new Event("loadeddata"));
					});
				}
			});
		},
	);
	let seeking = false;
	vi.spyOn(HTMLMediaElement.prototype, "seeking", "get").mockImplementation(
		() => seeking,
	);
	vi.spyOn(HTMLMediaElement.prototype, "currentTime", "set").mockImplementation(
		function (this: HTMLMediaElement) {
			seeking = true;
			if (encoder.crash && encoder.frames > 0) return;
			queueMicrotask(() => {
				seeking = false;
				this.dispatchEvent(new Event(seekEvent));
			});
		},
	);
	vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
	vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
	vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
	vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
		drawImage,
		canvas: { width: 160, height: 90 },
		fillRect: vi.fn(),
		clearRect: vi.fn(),
		getImageData: () => ({ data: new Uint8ClampedArray(4) }),
	} as unknown as CanvasRenderingContext2D);
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await act(async () =>
		root.render(
			createElement(MediaFormatConverter, {
				initialConversionPath: "mp4-to-gif",
			}),
		),
	);
	const input = container.querySelector("input[type=file]");
	if (!(input instanceof HTMLInputElement))
		throw new Error("Missing file input");
	Object.defineProperty(input, "files", {
		value: [new File(["media"], "clip.mp4", { type: "video/mp4" })],
	});
	await act(async () =>
		input.dispatchEvent(new Event("change", { bubbles: true })),
	);
});
afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

async function convert() {
	const button = Array.from(container.querySelectorAll("button")).find(
		(button) => button.textContent === "Convert to GIF",
	);
	if (!button) throw new Error("Missing conversion action");
	const released = Promise.withResolvers<void>();
	vi.mocked(URL.revokeObjectURL).mockImplementationOnce(() =>
		released.resolve(),
	);
	await act(async () => {
		button.click();
		await released.promise;
	});
}
function expectFailure(message: string) {
	expect(container.textContent).toContain(message);
	expect(container.textContent).not.toContain("Converting...");
	expect(container.textContent).not.toContain("Download GIF");
	expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:input");
	expect(videos[0]?.hasAttribute("src")).toBe(false);
	expect(HTMLMediaElement.prototype.load).toHaveBeenCalled();
}

it.each(["metadata", "seek"])(
	"surfaces a video %s error and allows retry",
	async (phase) => {
		if (phase === "metadata") srcEvent = "error";
		else seekEvent = "error";
		await convert();
		expectFailure("Your browser could not read this video for GIF conversion.");
		srcEvent = "loadedmetadata";
		seekEvent = "seeked";
		await convert();
		expect(container.textContent).toContain("Download GIF");
	},
);

it("releases the input when playback rejects", async () => {
	vi.mocked(HTMLMediaElement.prototype.play).mockRejectedValueOnce(
		new Error("Playback unavailable"),
	);
	await convert();
	expectFailure("Playback unavailable");
});

it("releases the input when the GIF encoder cannot initialize", async () => {
	encoder.fail = true;
	await convert();
	expectFailure("Encoder unavailable");
});

it("surfaces a frame drawing failure instead of leaving a pending seek", async () => {
	drawImage.mockImplementationOnce(() => {
		throw new Error("Frame could not be drawn");
	});
	await convert();
	expectFailure("Frame could not be drawn");
});

it("releases the input when assigning the video source throws", async () => {
	sourceThrows = true;
	await convert();
	expectFailure("Video source unavailable");
});

it("uses the loaded first frame when the browser ignores the 1 ms seek", async () => {
	vi.spyOn(
		HTMLMediaElement.prototype,
		"currentTime",
		"set",
	).mockImplementationOnce(() => {});
	await convert();
	expect(container.textContent).toContain("Download GIF");
	expect(encoder.frames).toBe(15);
});

it("keeps successful frame capture and the downloadable GIF", async () => {
	await convert();
	expect(container.textContent).toContain("Download GIF");
	expect(encoder.frames).toBe(15);
	expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:input");
	expect(URL.revokeObjectURL).not.toHaveBeenCalledWith("blob:output");
});

it("cancels a pending seek on worker failure and allows another conversion", async () => {
	const added = vi.spyOn(HTMLMediaElement.prototype, "addEventListener");
	const removed = vi.spyOn(HTMLMediaElement.prototype, "removeEventListener");
	encoder.crash = true;
	await convert();
	expectFailure("GIF encoding failed");
	expect(encoder.terminated).toHaveBeenCalledTimes(2);
	expect(videos[0]?.seeking).toBe(true);
	for (const [event, listener] of added.mock.calls) {
		if (event === "seeked" || event === "error")
			expect(removed).toHaveBeenCalledWith(event, listener);
	}
	encoder.crash = false;
	await convert();
	expect(container.textContent).toContain("Download GIF");
	expect(encoder.terminated).toHaveBeenCalledTimes(4);
});
