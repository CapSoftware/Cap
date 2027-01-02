// @vitest-environment jsdom

import { act, type ButtonHTMLAttributes, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SpeedController } from "@/components/tools/SpeedController";

const needsAudioTrack = vi.hoisted(() => vi.fn());
vi.mock("@/lib/tool-audio", async (original) => ({
	...(await original<typeof import("@/lib/tool-audio")>()),
	needsAudioTrack,
}));
vi.mock("@cap/ui", () => ({
	Button: (props: ButtonHTMLAttributes<HTMLButtonElement>) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));

interface MockTrack {
	kind: string;
	stop: ReturnType<typeof vi.fn>;
	clone?: () => MockTrack;
}

interface MockStream {
	tracks: MockTrack[];
	addTrack: (track: MockTrack) => void;
	getTracks: () => MockTrack[];
}

class MockAudioContext {
	state = "running";
	static instances: MockAudioContext[] = [];
	static sharedAudioStopCalls: ReturnType<typeof vi.fn>[] = [];
	close = vi.fn().mockResolvedValue(undefined);
	destination = {};
	private connected = new WeakSet<HTMLMediaElement>();

	constructor() {
		MockAudioContext.instances.push(this);
	}

	createMediaElementSource(element: HTMLMediaElement) {
		if (this.connected.has(element)) {
			throw new DOMException("Already connected", "InvalidStateError");
		}
		this.connected.add(element);
		return { connect: vi.fn() };
	}

	createMediaStreamDestination() {
		const sharedStop = vi.fn();
		MockAudioContext.sharedAudioStopCalls.push(sharedStop);
		const sharedTrack: MockTrack = {
			kind: "audio",
			stop: sharedStop,
			clone: () => ({
				kind: "audio",
				stop: vi.fn(),
			}),
		};
		return {
			stream: {
				getAudioTracks: () => [sharedTrack],
			},
		};
	}
}

class MockRecorder {
	onerror: (() => void) | null = null;
	static instances: MockRecorder[] = [];
	static supportedTypes = new Set<string>();
	static isTypeSupported(type: string) {
		return MockRecorder.supportedTypes.has(type);
	}
	state = "inactive";
	stream: MockStream;
	mimeType: string;
	ondataavailable: ((event: { data: Blob }) => void) | null = null;
	onstop: (() => void) | null = null;

	constructor(stream: MockStream, options: { mimeType: string }) {
		this.stream = stream;
		this.mimeType = options.mimeType;
		MockRecorder.instances.push(this);
	}

	start() {
		this.state = "recording";
	}

	stop() {
		this.state = "inactive";
		const chunk = new Blob(["video-bytes"], { type: this.mimeType });
		queueMicrotask(() => {
			this.ondataavailable?.({ data: chunk });
			this.onstop?.();
		});
	}
}

function createRafQueue() {
	let nextId = 1;
	const pending = new Map<number, FrameRequestCallback>();
	return {
		request(cb: FrameRequestCallback) {
			const id = nextId++;
			pending.set(id, cb);
			return id;
		},
		cancel(id: number) {
			pending.delete(id);
		},
		flushNext() {
			const next = pending.entries().next();
			if (next.done) return false;
			const [id, cb] = next.value;
			pending.delete(id);
			cb(0);
			return true;
		},
	};
}

async function flushMicrotasks(turns = 4) {
	for (let i = 0; i < turns; i++) {
		await Promise.resolve();
	}
}

let root: Root;
let mounted: boolean;
let container: HTMLDivElement;
let createdVideos: HTMLVideoElement[];
let originalCreateUrl: typeof URL.createObjectURL;
let originalRevokeUrl: typeof URL.revokeObjectURL;
let captureDescriptor: PropertyDescriptor | undefined;
let rafQueue: ReturnType<typeof createRafQueue>;

beforeEach(() => {
	vi.useFakeTimers();
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	MockRecorder.instances = [];
	needsAudioTrack.mockReset().mockResolvedValue(true);
	MockRecorder.supportedTypes = new Set(["video/mp4"]);
	MockAudioContext.instances = [];
	MockAudioContext.sharedAudioStopCalls = [];
	createdVideos = [];
	rafQueue = createRafQueue();

	vi.stubGlobal("MediaRecorder", MockRecorder);
	vi.stubGlobal("AudioContext", MockAudioContext);
	vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) =>
		rafQueue.request(cb),
	);
	vi.stubGlobal("cancelAnimationFrame", (id: number) => rafQueue.cancel(id));
	vi.spyOn(console, "log").mockImplementation(() => {});
	vi.spyOn(console, "warn").mockImplementation(() => {});
	vi.spyOn(console, "error").mockImplementation(() => {});

	const createElement = document.createElement.bind(document);
	vi.spyOn(document, "createElement").mockImplementation((tag, options) => {
		const element = createElement(tag, options);
		if (element instanceof HTMLVideoElement) {
			Object.defineProperty(element, "mozHasAudio", {
				configurable: true,
				get: () => true,
			});
			Object.defineProperties(element, {
				videoWidth: { configurable: true, value: 320 },
				videoHeight: { configurable: true, value: 180 },
			});
			createdVideos.push(element);
		}
		return element;
	});

	vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
	vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
	vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
		drawImage: vi.fn(),
	} as unknown as CanvasRenderingContext2D);

	captureDescriptor = Object.getOwnPropertyDescriptor(
		HTMLCanvasElement.prototype,
		"captureStream",
	);
	Object.defineProperty(HTMLCanvasElement.prototype, "captureStream", {
		configurable: true,
		value: (): MockStream => {
			const tracks: MockTrack[] = [];
			return {
				tracks,
				addTrack(track) {
					tracks.push(track);
				},
				getTracks() {
					return tracks;
				},
			};
		},
	});

	originalCreateUrl = URL.createObjectURL;
	originalRevokeUrl = URL.revokeObjectURL;
	let urlIndex = 0;
	URL.createObjectURL = () => `blob:test-${++urlIndex}`;
	URL.revokeObjectURL = vi.fn();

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
	if (captureDescriptor) {
		Object.defineProperty(
			HTMLCanvasElement.prototype,
			"captureStream",
			captureDescriptor,
		);
	} else {
		Reflect.deleteProperty(HTMLCanvasElement.prototype, "captureStream");
	}
	vi.useRealTimers();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

function findButton(label: string) {
	return Array.from(container.querySelectorAll("button")).find((el) =>
		el.textContent?.includes(label),
	);
}

describe("SpeedController", () => {
	it.each([true, false])(
		"closes Speed audio and only offers nonempty output (data: %s)",
		async (hasData) => {
			await act(async () => {
				root.render(createElement(SpeedController));
				mounted = true;
			});
			const input = container.querySelector(
				"input[type=file]",
			) as HTMLInputElement;
			Object.defineProperty(input, "files", {
				configurable: true,
				value: [new File(["mp4"], "clip.mp4", { type: "video/mp4" })],
			});
			await act(async () => {
				input.dispatchEvent(new Event("change", { bubbles: true }));
			});
			const probeVideo = createdVideos.at(-1) as HTMLVideoElement;
			Object.defineProperty(probeVideo, "duration", {
				configurable: true,
				value: 4,
			});
			await act(async () => {
				probeVideo.dispatchEvent(new Event("loadedmetadata"));
			});

			await act(async () => {
				findButton("Speed Up Video")?.click();
			});
			expect(MockAudioContext.instances).toHaveLength(1);
			const processingVideo = createdVideos.at(-1) as HTMLVideoElement;
			Object.defineProperty(processingVideo, "duration", {
				configurable: true,
				value: 4,
			});
			await act(async () => {
				processingVideo.dispatchEvent(new Event("canplay"));
				await flushMicrotasks();
			});

			expect(MockRecorder.instances).toHaveLength(1);
			expect(MockRecorder.instances[0]?.stream.tracks).toHaveLength(1);
			expect(MockAudioContext.instances).toHaveLength(1);

			await act(async () => {
				if (!hasData) {
					const recorder = MockRecorder.instances[0];
					if (recorder) recorder.ondataavailable = null;
				}
				processingVideo.dispatchEvent(new Event("ended"));
				await vi.advanceTimersByTimeAsync(500);
				await flushMicrotasks();
			});

			expect(container.textContent?.includes("Download")).toBe(hasData);
			if (!hasData)
				expect(container.textContent).toContain("couldn't record the video");
			expect(MockAudioContext.instances[0]?.close).toHaveBeenCalledOnce();
			expect(vi.getTimerCount()).toBe(0);
		},
	);
});
