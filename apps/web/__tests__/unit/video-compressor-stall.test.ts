// @vitest-environment jsdom

import { act, type ButtonHTMLAttributes, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { trackEvent } from "@/app/utils/analytics";
import { VideoCompressor } from "@/components/tools/VideoCompressor";

const encoder = vi.hoisted(() => ({
	execute: vi.fn<() => Promise<void>>(),
	cancel: vi.fn<() => Promise<void>>(),
	dispose: vi.fn(),
	getColorSpace: vi.fn(async () => ({ matrix: "bt709" })),
	onProgress: undefined as ((progress: number) => void) | undefined,
	onWrite: undefined as (() => void) | undefined,
	outputState: "started",
	isValid: true,
	discardedTracks: [],
}));
vi.mock("@cap/ui", () => ({
	Button: (props: ButtonHTMLAttributes<HTMLButtonElement>) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));
vi.mock("@/lib/mp4-presentation", () => ({
	getMp4Trim: async () => undefined,
}));
vi.mock("mediabunny", () => ({
	ALL_FORMATS: [],
	BlobSource: class {},
	BufferTarget: class {
		buffer = new ArrayBuffer(128);
	},
	Conversion: {
		init: async ({
			video,
			input,
		}: {
			video: (track: unknown) => Promise<unknown>;
			input: { getPrimaryVideoTrack: () => Promise<unknown> };
		}) => {
			await video(await input.getPrimaryVideoTrack());
			return encoder;
		},
	},
	Input: class {
		getPrimaryVideoTrack = async () => ({
			displayWidth: 1920,
			getColorSpace: encoder.getColorSpace,
			displayHeight: 1080,
			computePacketStats: async () => ({ averagePacketRate: 30 }),
		});
		computeDuration = async () => 60;
		dispose = encoder.dispose;
	},
	Mp4OutputFormat: class {},
	Output: class {
		target = {
			buffer: new ArrayBuffer(128),
			on: (_: string, listener: () => void) => {
				encoder.onWrite = listener;
			},
		};
		get state() {
			return encoder.outputState;
		}
	},
	canEncodeVideo: async () => true,
	canEncodeAudio: async () => true,
}));
let finish: ReturnType<typeof Promise.withResolvers<void>>;
let root: Root;
let container: HTMLDivElement;
const button = (label: string) =>
	Array.from(container.querySelectorAll("button")).find(
		(el) => el.textContent === label,
	);
beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	for (const type of [
		"VideoEncoder",
		"VideoDecoder",
		"AudioEncoder",
		"AudioDecoder",
	])
		vi.stubGlobal(type, class {});
	vi.spyOn(console, "error").mockImplementation(() => {});
	vi.stubGlobal(
		"URL",
		class extends URL {
			static override createObjectURL() {
				return "blob:compressed";
			}
			static override revokeObjectURL() {}
		},
	);
	vi.mocked(trackEvent).mockClear();
	encoder.cancel.mockReset().mockReturnValue(new Promise<void>(() => {}));
	finish = Promise.withResolvers<void>();
	const started = Promise.withResolvers<void>();
	encoder.execute.mockReset().mockImplementationOnce(() => {
		started.resolve();
		return finish.promise;
	});
	encoder.dispose.mockClear();
	encoder.getColorSpace.mockClear();
	encoder.onProgress = undefined;
	encoder.outputState = "started";
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await act(async () => root.render(createElement(VideoCompressor)));
	const picker = container.querySelector(
		"input[type=file]",
	) as HTMLInputElement;
	Object.defineProperty(picker, "files", {
		value: [new File(["sample"], "sample.mp4", { type: "video/mp4" })],
	});
	await act(async () => {
		picker.dispatchEvent(new Event("change", { bubbles: true }));
	});
	vi.useFakeTimers({
		toFake: [
			"Date",
			"setTimeout",
			"clearTimeout",
			"setInterval",
			"clearInterval",
		],
	});
	await act(async () => {
		button("Compress video")?.click();
		await started.promise;
	});
	expect(encoder.execute).toHaveBeenCalledOnce();
});
afterEach(() => {
	act(() => root.unmount());
	container.remove();
	vi.useRealTimers();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});
it("reads the track colour before compression begins", async () => {
	expect(encoder.getColorSpace).toHaveBeenCalledOnce();
	expect(encoder.getColorSpace).toHaveBeenCalledBefore(encoder.execute);
	await act(async () => {
		finish.resolve();
	});
});

it("releases a stalled conversion even if cancellation never resolves, then allows reset", async () => {
	act(() => encoder.onProgress?.(0.08));
	await vi.advanceTimersByTimeAsync(20_000);
	act(() => encoder.onProgress?.(0.08));
	await vi.advanceTimersByTimeAsync(9000);
	expect(encoder.cancel).not.toHaveBeenCalled();
	await act(async () => {
		await vi.advanceTimersByTimeAsync(1000);
	});
	expect(container.querySelector('[role="alert"]')?.textContent).toBe(
		"Your browser can't compress video on this device. Try the latest Chrome or Edge on a desktop computer.",
	);
	expect(encoder.cancel).toHaveBeenCalledOnce();
	expect(encoder.dispose).toHaveBeenCalledOnce();
	expect(encoder.onProgress).toBeUndefined();
	expect(button("Reset")?.disabled).toBe(false);
	act(() => button("Reset")?.click());
	expect(container.textContent).not.toContain("sample.mp4");
	expect(container.querySelector('[role="alert"]')).toBeNull();
	expect(encoder.cancel).toHaveBeenCalledOnce();
	expect(trackEvent).not.toHaveBeenCalledWith(
		"video_compressor_completed",
		expect.anything(),
	);
});
it("lets a slow conversion finish while it moves ahead every 20 seconds", async () => {
	for (const value of [0.01, 0.011, 0.012]) {
		await vi.advanceTimersByTimeAsync(20_000);
		act(() => encoder.onProgress?.(value));
	}
	await act(async () => finish.resolve());
	expect(button("Download MP4")).toBeDefined();
	expect(encoder.cancel).not.toHaveBeenCalled();
	expect(encoder.dispose).toHaveBeenCalledOnce();
	expect(container.querySelector('[role="alert"]')).toBeNull();
});
it("lets a conversion finish that still writes after its progress ended", async () => {
	act(() => encoder.onProgress?.(1));
	for (let i = 0; i < 3; i++) {
		await vi.advanceTimersByTimeAsync(20_000);
		encoder.onWrite?.();
	}
	await act(async () => finish.resolve());
	expect(button("Download MP4")).toBeDefined();
	expect(encoder.cancel).not.toHaveBeenCalled();
});
it("counts a five-minute sleep as one tick and finishes after progress resumes", async () => {
	act(() => encoder.onProgress?.(0.25));
	vi.setSystemTime(Date.now() + 300_000);
	await vi.advanceTimersToNextTimerAsync();
	expect(encoder.cancel).not.toHaveBeenCalled();
	act(() => encoder.onProgress?.(0.26));
	await vi.advanceTimersByTimeAsync(20_000);
	await act(async () => finish.resolve());
	expect(button("Download MP4")).toBeDefined();
	expect(encoder.cancel).not.toHaveBeenCalled();
	expect(encoder.dispose).toHaveBeenCalledOnce();
	expect(container.querySelector('[role="alert"]')).toBeNull();
});
it("keeps a file that needs 100 seconds to finalize after 25 seconds without progress", async () => {
	await vi.advanceTimersByTimeAsync(25_000);
	encoder.outputState = "finalizing";
	await vi.advanceTimersByTimeAsync(100_000);
	await act(async () => finish.resolve());
	expect(button("Download MP4")).toBeDefined();
	expect(encoder.cancel).not.toHaveBeenCalled();
	expect(encoder.dispose).toHaveBeenCalledOnce();
	expect(container.querySelector('[role="alert"]')).toBeNull();
});
it("allows reset after 120 seconds without progress when finalizing", async () => {
	await vi.advanceTimersByTimeAsync(25_000);
	encoder.outputState = "finalizing";
	await vi.advanceTimersByTimeAsync(119_000);
	expect(encoder.cancel).not.toHaveBeenCalled();
	await act(async () => {
		await vi.advanceTimersByTimeAsync(1000);
	});
	expect(container.querySelector('[role="alert"]')?.textContent).toBe(
		"Your browser can't compress video on this device. Try the latest Chrome or Edge on a desktop computer.",
	);
	expect(encoder.cancel).toHaveBeenCalledOnce();
	expect(encoder.dispose).toHaveBeenCalledOnce();
	expect(button("Reset")?.disabled).toBe(false);
});
