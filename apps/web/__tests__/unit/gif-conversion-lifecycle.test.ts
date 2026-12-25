// @vitest-environment jsdom

import { act, type ComponentProps, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MediaFormatConverter } from "@/components/tools/MediaFormatConverter";

vi.mock("@cap/ui", () => ({
	Button: (props: ComponentProps<"button">) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("next/link", () => ({
	default: ({ children, onClick, ...rest }: ComponentProps<"a">) =>
		createElement("a", { ...rest, onClick }, children),
}));
vi.mock("next/navigation", () => ({
	usePathname: () => "/tools/convert/mp4-to-gif",
	useRouter: () => ({ push: vi.fn() }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));

const mocks = vi.hoisted(() => ({
	framesAdded: [] as { delay?: number }[],
	gifAborted: false,
	emitProgress: null as ((progress: number) => void) | null,
	deferRender: false,
	finishRender: null as (() => void) | null,
	renderStarted: null as (() => void) | null,
	renderCompleted: null as (() => void) | null,
	webcodecsAborted: false,
	webcodecsConvertImpl: null as
		| (() => Promise<{ save: () => Promise<Blob> }>)
		| null,
}));

vi.mock("@remotion/media-parser", () => ({
	parseMedia: async () => ({
		durationInSeconds: 1,
		dimensions: { width: 320, height: 180 },
		videoCodec: "h264",
	}),
	mediaParserController: () => ({ abort: vi.fn() }),
	hasBeenAborted: () => false,
}));

vi.mock("@remotion/webcodecs", () => ({
	webcodecsController: () => ({
		abort() {
			mocks.webcodecsAborted = true;
		},
	}),
	convertMedia: async () => {
		if (mocks.webcodecsConvertImpl) {
			return mocks.webcodecsConvertImpl();
		}
		return {
			save: async () => new Blob(["mp4"], { type: "video/mp4" }),
		};
	},
}));

vi.mock("gif.js", () => ({
	default: class {
		private handlers = new Map<string, (...args: unknown[]) => void>();
		addFrame(_canvas: unknown, options: { delay?: number }) {
			mocks.framesAdded.push(options);
		}
		on(event: string, callback: (...args: unknown[]) => void) {
			this.handlers.set(event, callback);
		}
		abort() {
			mocks.gifAborted = true;
		}
		render() {
			mocks.emitProgress = (progress: number) => {
				this.handlers.get("progress")?.(progress);
			};
			const complete = () => {
				this.handlers.get("finished")?.(
					new Blob(["GIF89a"], { type: "image/gif" }),
				);
				mocks.renderCompleted?.();
			};
			if (mocks.deferRender) {
				mocks.finishRender = complete;
				mocks.renderStarted?.();
			} else {
				complete();
			}
		}
	},
}));

async function flushMicrotasks(turns = 6) {
	for (let i = 0; i < turns; i++) {
		await Promise.resolve();
	}
}

let root: Root;
let mounted: boolean;
let container: HTMLDivElement;
let videoDuration: number;
let currentTime: number;
let readyState: number;
let noOpSeekAtZero: boolean;
let eventLog: string[];
let revokedUrls: string[];
let originalCreateUrl: typeof URL.createObjectURL;
let originalRevokeUrl: typeof URL.revokeObjectURL;
let addedResizeShim: boolean;

beforeEach(() => {
	mocks.framesAdded = [];
	mocks.gifAborted = false;
	mocks.emitProgress = null;
	mocks.deferRender = false;
	mocks.finishRender = null;
	mocks.renderStarted = null;
	mocks.renderCompleted = null;
	mocks.webcodecsAborted = false;
	mocks.webcodecsConvertImpl = null;

	videoDuration = 1;
	currentTime = 0;
	readyState = 0;
	noOpSeekAtZero = false;
	eventLog = [];
	revokedUrls = [];
	addedResizeShim = false;

	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal("MediaRecorder", { isTypeSupported: () => true });
	vi.stubGlobal("VideoDecoder", class {});
	vi.stubGlobal("AudioDecoder", class {});
	vi.spyOn(console, "log").mockImplementation(() => {});
	vi.spyOn(console, "error").mockImplementation(() => {});

	originalCreateUrl = URL.createObjectURL;
	originalRevokeUrl = URL.revokeObjectURL;
	let urlIndex = 0;
	URL.createObjectURL = (blob: Blob | MediaSource) => {
		const isOutput =
			blob instanceof Blob &&
			!(blob instanceof File) &&
			(blob.type === "image/gif" || blob.type === "video/mp4");
		return isOutput ? `blob:output-${++urlIndex}` : `blob:input-${++urlIndex}`;
	};
	URL.revokeObjectURL = (url: string) => {
		revokedUrls.push(url);
	};

	const origDesc = Object.getOwnPropertyDescriptor(
		ArrayBuffer.prototype,
		"resize",
	);
	if (!origDesc) {
		addedResizeShim = true;
		Object.defineProperty(ArrayBuffer.prototype, "resize", {
			configurable: true,
			value: () => {},
		});
	}

	const createElement = document.createElement.bind(document);
	vi.spyOn(document, "createElement").mockImplementation((tag, options) => {
		const element = createElement(tag, options);
		if (element instanceof HTMLVideoElement) {
			Object.defineProperty(element, "duration", {
				configurable: true,
				get: () => videoDuration,
			});
			Object.defineProperty(element, "readyState", {
				configurable: true,
				get: () => readyState,
			});
			Object.defineProperty(element, "src", {
				configurable: true,
				get: () => element.getAttribute("src") ?? "",
				set: (val: string) => {
					element.setAttribute("src", val);
					if (val) {
						queueMicrotask(() => {
							readyState = 1;
							element.dispatchEvent(new Event("loadedmetadata"));
							queueMicrotask(() => {
								readyState = 2;
								eventLog.push("loadeddata");
								element.dispatchEvent(new Event("loadeddata"));
							});
						});
					}
				},
			});
			Object.defineProperty(element, "currentTime", {
				configurable: true,
				get: () => currentTime,
				set: (val: number) => {
					const prev = currentTime;
					currentTime = val;
					if (noOpSeekAtZero && Math.abs(val - prev) < 1e-6) {
						return;
					}
					if (!Number.isNaN(val)) {
						queueMicrotask(() => {
							eventLog.push(`seeked:${val}`);
							element.dispatchEvent(new Event("seeked"));
						});
					}
				},
			});
		}
		return element;
	});

	vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
	vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
	vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
	vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
		drawImage: vi.fn(() => {
			eventLog.push(`draw:${currentTime}`);
		}),
	} as unknown as CanvasRenderingContext2D);

	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	mounted = false;
});

afterEach(async () => {
	if (mounted) {
		await act(async () => {
			root.unmount();
		});
	}
	container.remove();
	URL.createObjectURL = originalCreateUrl;
	URL.revokeObjectURL = originalRevokeUrl;
	if (addedResizeShim) {
		Reflect.deleteProperty(ArrayBuffer.prototype, "resize");
	}
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

async function mountAndSelectFile(
	conversionPath: string,
	file: File,
): Promise<void> {
	await act(async () => {
		root.render(
			createElement(MediaFormatConverter, {
				initialConversionPath: conversionPath,
			}),
		);
		mounted = true;
		await flushMicrotasks();
	});
	const input = container.querySelector("input[type=file]") as HTMLInputElement;
	Object.defineProperty(input, "files", {
		configurable: true,
		value: [file],
	});
	await act(async () => {
		input.dispatchEvent(new Event("change", { bubbles: true }));
	});
}

function findButton(label: string) {
	return Array.from(container.querySelectorAll("button")).find(
		(el) => el.textContent === label,
	);
}

describe("MediaFormatConverter", () => {
	it("paints frame 0 before the first draw when t=0 seek is a no-op", async () => {
		noOpSeekAtZero = true;
		const finished = Promise.withResolvers<void>();
		mocks.renderCompleted = () => finished.resolve();

		await mountAndSelectFile(
			"mp4-to-gif",
			new File(["mp4"], "clip.mp4", { type: "video/mp4" }),
		);

		await act(async () => {
			findButton("Convert to GIF")?.click();
			await finished.promise;
			await flushMicrotasks();
		});

		expect(findButton("Download GIF")).toBeDefined();
		const firstDraw = eventLog.findIndex((entry) => entry.startsWith("draw:"));
		expect(firstDraw).toBeGreaterThan(-1);
		expect(eventLog[firstDraw]).toBe("draw:0");
		const beforeDraw = eventLog.slice(0, firstDraw);
		expect(beforeDraw).toContain("loadeddata");
		expect(beforeDraw).toContain("seeked:0");
	});

	it("releases the file on unmount even when play is pending", async () => {
		const started = Promise.withResolvers<void>();
		const playback = Promise.withResolvers<void>();
		vi.mocked(HTMLMediaElement.prototype.play).mockImplementationOnce(() => {
			started.resolve();
			return playback.promise;
		});
		await mountAndSelectFile(
			"mp4-to-gif",
			new File(["mp4"], "clip.mp4", { type: "video/mp4" }),
		);
		await act(async () => {
			findButton("Convert to GIF")?.click();
			await started.promise;
			root.unmount();
			mounted = false;
		});
		expect(revokedUrls).toEqual(["blob:input-1"]);
		expect(HTMLMediaElement.prototype.load).toHaveBeenCalledOnce();
		playback.resolve();
		await flushMicrotasks();
		expect(revokedUrls).toEqual(["blob:input-1"]);
		expect(mocks.framesAdded).toHaveLength(0);
	});

	it("handles clips shorter than one frame interval", async () => {
		videoDuration = 0.05;
		const finished = Promise.withResolvers<void>();
		mocks.renderCompleted = () => finished.resolve();

		await mountAndSelectFile(
			"mp4-to-gif",
			new File(["mp4"], "tiny.mp4", { type: "video/mp4" }),
		);

		await act(async () => {
			findButton("Convert to GIF")?.click();
			await finished.promise;
			await flushMicrotasks();
		});

		expect(mocks.framesAdded.length).toBeGreaterThanOrEqual(1);
		expect(
			mocks.framesAdded.every((frame) => Number.isFinite(frame.delay)),
		).toBe(true);
	});

	it("rejects non-finite video durations", async () => {
		videoDuration = Number.POSITIVE_INFINITY;
		await mountAndSelectFile(
			"mp4-to-gif",
			new File(["mp4"], "stream.mp4", { type: "video/mp4" }),
		);

		await act(async () => {
			findButton("Convert to GIF")?.click();
			await flushMicrotasks(10);
		});

		expect(container.textContent).toContain("valid video duration");
		expect(currentTime).toBe(0);
	});

	it("keeps progress monotonic through capture and encoding", async () => {
		mocks.deferRender = true;
		const renderStarted = Promise.withResolvers<void>();
		const finished = Promise.withResolvers<void>();
		mocks.renderStarted = () => renderStarted.resolve();
		mocks.renderCompleted = () => finished.resolve();

		await mountAndSelectFile(
			"mp4-to-gif",
			new File(["mp4"], "clip.mp4", { type: "video/mp4" }),
		);

		await act(async () => {
			findButton("Convert to GIF")?.click();
			await renderStarted.promise;
		});
		expect(container.textContent).toContain("Converting... 50%");

		await act(async () => {
			mocks.emitProgress?.(0.02);
		});
		expect(container.textContent).toContain("Converting... 51%");

		await act(async () => {
			mocks.emitProgress?.(0.5);
		});
		expect(container.textContent).toContain("Converting... 73%");

		await act(async () => {
			mocks.finishRender?.();
			await finished.promise;
			await flushMicrotasks();
		});
		expect(findButton("Download GIF")).toBeDefined();
	});

	it("drops output when switching formats mid-encode", async () => {
		mocks.deferRender = true;
		const renderStarted = Promise.withResolvers<void>();
		mocks.renderStarted = () => renderStarted.resolve();

		await mountAndSelectFile(
			"mp4-to-gif",
			new File(["mp4"], "clip.mp4", { type: "video/mp4" }),
		);

		await act(async () => {
			findButton("Convert to GIF")?.click();
			await renderStarted.promise;
		});

		const switchToWebm = container.querySelector(
			'[aria-label="Convert to WEBM format"]',
		) as HTMLAnchorElement;
		await act(async () => {
			switchToWebm.click();
			mocks.finishRender?.();
			await flushMicrotasks(10);
		});

		expect(mocks.gifAborted).toBe(true);
		expect(container.textContent).not.toContain("Conversion complete!");
	});

	it("aborts active work and revokes object URLs on unmount", async () => {
		await mountAndSelectFile(
			"webm-to-mp4",
			new File(["webm"], "clip.webm", { type: "video/webm" }),
		);

		await act(async () => {
			findButton("Convert to MP4")?.click();
			await flushMicrotasks(10);
		});
		expect(findButton("Download MP4")).toBeDefined();
		expect(revokedUrls).toEqual([]);

		await act(async () => {
			root.unmount();
			mounted = false;
		});
		expect(revokedUrls).toEqual(["blob:output-1"]);

		root = createRoot(container);
		const secondStarted = Promise.withResolvers<void>();
		mocks.webcodecsConvertImpl = () => {
			secondStarted.resolve();
			return new Promise<{ save: () => Promise<Blob> }>(() => {});
		};

		await mountAndSelectFile(
			"webm-to-mp4",
			new File(["webm"], "second.webm", { type: "video/webm" }),
		);

		await act(async () => {
			findButton("Convert to MP4")?.click();
			await secondStarted.promise;
		});

		await act(async () => {
			root.unmount();
			mounted = false;
		});
		expect(mocks.webcodecsAborted).toBe(true);
	});
});
