// @vitest-environment jsdom

import { act, type ComponentProps, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	getMimeType,
	MediaFormatConverter,
} from "@/components/tools/MediaFormatConverter";
import { convertVideoToMp4 } from "@/lib/media-converters";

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

vi.mock("@/lib/media-converters", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/media-converters")>()),
	convertVideoToMp4: vi.fn(),
}));

const mocks = vi.hoisted(() => ({
	framesAdded: [] as { delay?: number }[],
	gifAborted: false,
	pending: [] as (() => void)[],
	deferRender: false,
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

class TestWorker {
	onmessage?: (event: {
		data: { index: number; data: Uint8Array[]; cursor: number };
	}) => void;
	terminate() {
		mocks.gifAborted = true;
	}
	postMessage(frame: { index: number; delay: number; last: boolean }) {
		mocks.framesAdded.push(frame);
		const complete = () => {
			this.onmessage?.({
				data: { index: frame.index, data: [new Uint8Array([1])], cursor: 1 },
			});
			if (frame.last) mocks.renderCompleted?.();
		};
		if (mocks.deferRender) {
			mocks.pending.push(complete);
			if (mocks.pending.length === 2) mocks.renderStarted?.();
		} else {
			queueMicrotask(complete);
		}
	}
}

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
let emptyDraws: number;
let cornerLogo: boolean;
let eventLog: string[];
let revokedUrls: string[];
let originalCreateUrl: typeof URL.createObjectURL;
let originalRevokeUrl: typeof URL.revokeObjectURL;
let addedResizeShim: boolean;

beforeEach(() => {
	mocks.framesAdded = [];
	mocks.gifAborted = false;
	mocks.pending = [];
	vi.stubGlobal("Worker", TestWorker);
	mocks.deferRender = false;
	mocks.renderStarted = null;
	mocks.renderCompleted = null;
	mocks.webcodecsAborted = false;
	mocks.webcodecsConvertImpl = null;

	videoDuration = 1;
	currentTime = 0;
	readyState = 0;
	noOpSeekAtZero = false;
	emptyDraws = 0;
	cornerLogo = false;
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
	URL.createObjectURL = vi.fn((blob: Blob | MediaSource) => {
		const isOutput =
			blob instanceof Blob &&
			!(blob instanceof File) &&
			(blob.type === "image/gif" || blob.type === "video/mp4");
		return isOutput ? `blob:output-${++urlIndex}` : `blob:input-${++urlIndex}`;
	});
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
	let alpha = 255;
	vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
		canvas: { width: 320, height: 180 },
		fillRect: vi.fn(),
		getImageData: (_x: number, _y: number, width: number, height: number) => {
			const data = new Uint8ClampedArray(width * height * 4);
			data[3] = cornerLogo ? 0 : alpha;
			if (width > 1) {
				eventLog.push("full read");
				if (cornerLogo) data[data.length - 1] = 128;
			}
			return { data };
		},
		drawImage: vi.fn((source: CanvasImageSource) => {
			if (!(source instanceof HTMLVideoElement)) return;
			alpha = emptyDraws-- > 0 ? 0 : 255;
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

	it.each([
		{ empty: 0, logo: false, draws: 1, scans: 0 },
		{ empty: 1, logo: false, draws: 2, scans: 1 },
		{ empty: 2, logo: false, draws: 3, scans: 2 },
		{ empty: 3, logo: false, draws: 3, scans: 2 },
		{ empty: 0, logo: true, draws: 1, scans: 1 },
	])(
		"retries only an empty first frame (empty draws: $empty, corner logo: $logo)",
		async ({ empty, logo, draws, scans }) => {
			emptyDraws = empty;
			cornerLogo = logo;
			videoDuration = 0.2;
			const finished = Promise.withResolvers<void>();
			mocks.renderCompleted = () => finished.resolve();
			await mountAndSelectFile(
				"mp4-to-gif",
				new File(["mp4"], "start.mp4", { type: "video/mp4" }),
			);

			await act(async () => {
				findButton("Convert to GIF")?.click();
				await finished.promise;
			});

			expect(eventLog.filter((event) => event === "full read")).toHaveLength(
				mocks.framesAdded.length + scans,
			);
			expect(eventLog.filter((event) => event.startsWith("draw:"))).toEqual([
				...Array(draws).fill("draw:0"),
				`draw:${videoDuration / 3}`,
				`draw:${2 * (videoDuration / 3)}`,
			]);
			expect(mocks.framesAdded).toHaveLength(3);
			expect(findButton("Download GIF")).toBeDefined();
		},
	);

	it("recovers an empty first draw without AbortSignal.any or timeout", async () => {
		emptyDraws = 1;
		videoDuration = 0.2;
		await mountAndSelectFile(
			"mp4-to-gif",
			new File(["mp4"], "empty.mp4", { type: "video/mp4" }),
		);
		const released = Promise.withResolvers<void>();
		vi.mocked(HTMLMediaElement.prototype.load).mockImplementationOnce(() =>
			released.resolve(),
		);
		const methods = Object.getOwnPropertyDescriptors(AbortSignal);
		try {
			Reflect.deleteProperty(AbortSignal, "any");
			Reflect.deleteProperty(AbortSignal, "timeout");
			await act(async () => {
				findButton("Convert to GIF")?.click();
				await released.promise;
			});
		} finally {
			Object.defineProperties(AbortSignal, methods);
		}

		expect(eventLog.filter((event) => event === "draw:0")).toHaveLength(2);
		expect(findButton("Download GIF")).toBeDefined();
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
		expect(container.textContent).toContain("Converting... 11%");
		expect(mocks.framesAdded).toHaveLength(2);
		expect(
			eventLog.filter((event) => event.startsWith("seeked:")),
		).toHaveLength(4);

		await act(async () => {
			mocks.pending.pop()?.();
			await flushMicrotasks();
		});
		expect(container.textContent).toContain("Converting... 17%");
		expect(mocks.framesAdded).toHaveLength(3);

		await act(async () => {
			mocks.deferRender = false;
			for (const finish of mocks.pending) finish();
			await finished.promise;
			await flushMicrotasks();
		});
		expect(findButton("Download GIF")).toBeDefined();
	});

	it("asks for a new conversion when a GIF setting changes", async () => {
		mocks.deferRender = true;
		const renderStarted = Promise.withResolvers<void>();
		const finished = Promise.withResolvers<void>();
		mocks.renderStarted = () => renderStarted.resolve();
		mocks.renderCompleted = () => finished.resolve();
		await mountAndSelectFile(
			"mp4-to-gif",
			new File(["mp4"], "clip.mp4", { type: "video/mp4" }),
		);
		const dithering = container.querySelector(
			"input[type=checkbox]",
		) as HTMLInputElement;

		await act(async () => {
			findButton("Convert to GIF")?.click();
			await renderStarted.promise;
		});
		await act(async () => dithering.click());
		expect(dithering.checked).toBe(false);

		await act(async () => {
			mocks.deferRender = false;
			for (const finish of mocks.pending) finish();
			await finished.promise;
			await flushMicrotasks();
		});
		expect(findButton("Download GIF")).toBeDefined();

		await act(async () => dithering.click());
		expect(dithering.checked).toBe(true);
		expect(findButton("Download GIF")).toBeUndefined();
		expect(findButton("Convert to GIF")).toBeDefined();
		expect(revokedUrls).toEqual(["blob:input-1", "blob:output-2"]);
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
			for (const finish of mocks.pending) finish();
			await flushMicrotasks(10);
		});

		expect(mocks.gifAborted).toBe(true);
		expect(container.textContent).not.toContain("Conversion complete!");
	});

	it.each(["webm", "mkv"])(
		"releases the completed %s export exactly once on unmount",
		async (format) => {
			if (format === "webm") {
				vi.mocked(convertVideoToMp4).mockResolvedValueOnce(
					new Blob(["mp4"], { type: "video/mp4" }),
				);
			}
			await mountAndSelectFile(
				`${format}-to-mp4`,
				new File([format], `clip.${format}`, { type: getMimeType(format) }),
			);

			await act(async () => {
				findButton("Convert to MP4")?.click();
			});
			expect(findButton("Download MP4")).toBeDefined();
			expect(URL.createObjectURL).toHaveBeenCalledOnce();
			expect(revokedUrls).toEqual([]);

			await act(async () => {
				root.unmount();
				mounted = false;
			});
			expect(revokedUrls).toEqual(["blob:output-1"]);
		},
	);

	it.each(["webm", "mkv"])(
		"aborts the %s export on unmount and ignores a late result",
		async (format) => {
			const started = Promise.withResolvers<void>();
			const result = Promise.withResolvers<Blob>();
			const aborted = vi.fn();
			if (format === "webm") {
				vi.mocked(convertVideoToMp4).mockImplementationOnce((_, { signal }) => {
					signal.addEventListener("abort", aborted);
					started.resolve();
					return result.promise;
				});
			} else {
				mocks.webcodecsConvertImpl = async () => {
					started.resolve();
					return { save: () => result.promise };
				};
			}

			await mountAndSelectFile(
				`${format}-to-mp4`,
				new File([format], `clip.${format}`, { type: getMimeType(format) }),
			);
			await act(async () => {
				findButton("Convert to MP4")?.click();
				await started.promise;
			});
			if (format === "webm") expect(aborted).not.toHaveBeenCalled();
			else expect(mocks.webcodecsAborted).toBe(false);

			await act(async () => {
				root.unmount();
				mounted = false;
			});
			if (format === "webm") expect(aborted).toHaveBeenCalledOnce();
			else expect(mocks.webcodecsAborted).toBe(true);

			await act(async () => {
				result.resolve(new Blob(["late"], { type: "video/mp4" }));
				await result.promise;
			});
			expect(URL.createObjectURL).not.toHaveBeenCalled();
			expect(revokedUrls).toEqual([]);
		},
	);
});
