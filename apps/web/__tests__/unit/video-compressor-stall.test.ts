// @vitest-environment jsdom

import { type ButtonHTMLAttributes, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { trackEvent } from "@/app/utils/analytics";
import { VideoCompressor } from "@/components/tools/VideoCompressor";

const encoder = vi.hoisted(() => ({
	execute: vi.fn<() => Promise<void>>(),
	cancel: vi.fn<() => Promise<void>>(),
	dispose: vi.fn(),
	onProgress: undefined as ((progress: number) => void) | undefined,
	outputState: "started",
	isValid: true,
	discardedTracks: [],
}));
vi.mock("@cap/ui", () => ({
	Button: (props: ButtonHTMLAttributes<HTMLButtonElement>) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));
vi.mock("mediabunny", () => ({
	ALL_FORMATS: [],
	BlobSource: class {},
	BufferTarget: class {
		buffer = new ArrayBuffer(128);
	},
	Conversion: { init: async () => encoder },
	Input: class {
		getPrimaryVideoTrack = async () => ({
			displayWidth: 1920,
			displayHeight: 1080,
			computePacketStats: async () => ({ averagePacketRate: 30 }),
		});
		computeDuration = async () => 60;
		dispose = encoder.dispose;
	},
	Mp4OutputFormat: class {},
	Output: class {
		target = new Uint8Array(128);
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
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", false);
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
	encoder.onProgress = undefined;
	encoder.outputState = "started";
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	root.render(createElement(VideoCompressor));
	await vi.waitFor(() =>
		expect(container.querySelector("input[type=file]")).not.toBeNull(),
	);
	const picker = container.querySelector(
		"input[type=file]",
	) as HTMLInputElement;
	Object.defineProperty(picker, "files", {
		value: [new File(["sample"], "sample.mp4", { type: "video/mp4" })],
	});
	picker.dispatchEvent(new Event("change", { bubbles: true }));
	await vi.waitFor(() => expect(button("Compress video")).toBeDefined());
	vi.useFakeTimers({
		toFake: [
			"Date",
			"setTimeout",
			"clearTimeout",
			"setInterval",
			"clearInterval",
		],
	});
	button("Compress video")?.click();
	await started.promise;
	expect(encoder.execute).toHaveBeenCalledOnce();
});
afterEach(() => {
	root.unmount();
	container.remove();
	vi.useRealTimers();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});
it("releases a stalled conversion even if cancellation never resolves, then allows reset", async () => {
	encoder.onProgress?.(0.08);
	await vi.advanceTimersByTimeAsync(20_000);
	encoder.onProgress?.(0.08);
	await vi.advanceTimersByTimeAsync(9000);
	expect(encoder.cancel).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(1000);
	vi.useRealTimers();
	await vi.waitFor(() =>
		expect(container.querySelector('[role="alert"]')?.textContent).toBe(
			"Your browser can't compress video on this device. Try the latest Chrome or Edge on a desktop computer.",
		),
	);
	expect(encoder.cancel).toHaveBeenCalledOnce();
	expect(encoder.dispose).toHaveBeenCalledOnce();
	expect(encoder.onProgress).toBeUndefined();
	expect(button("Reset")?.disabled).toBe(false);
	button("Reset")?.click();
	await vi.waitFor(() =>
		expect(container.textContent).not.toContain("sample.mp4"),
	);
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
		encoder.onProgress?.(value);
	}
	finish.resolve();
	vi.useRealTimers();
	await vi.waitFor(() => expect(button("Download MP4")).toBeDefined());
	expect(encoder.cancel).not.toHaveBeenCalled();
	expect(encoder.dispose).toHaveBeenCalledOnce();
	expect(container.querySelector('[role="alert"]')).toBeNull();
});
it("counts a five-minute sleep as one tick and finishes after progress resumes", async () => {
	encoder.onProgress?.(0.25);
	vi.setSystemTime(Date.now() + 300_000);
	await vi.advanceTimersToNextTimerAsync();
	expect(encoder.cancel).not.toHaveBeenCalled();
	encoder.onProgress?.(0.26);
	await vi.advanceTimersByTimeAsync(20_000);
	finish.resolve();
	vi.useRealTimers();
	await vi.waitFor(() => expect(button("Download MP4")).toBeDefined());
	expect(encoder.cancel).not.toHaveBeenCalled();
	expect(encoder.dispose).toHaveBeenCalledOnce();
	expect(container.querySelector('[role="alert"]')).toBeNull();
});
it("keeps a file that finishes after 90 seconds of finalizing", async () => {
	encoder.outputState = "finalizing";
	await vi.advanceTimersByTimeAsync(90_000);
	finish.resolve();
	vi.useRealTimers();
	await vi.waitFor(() => expect(button("Download MP4")).toBeDefined());
	expect(encoder.cancel).not.toHaveBeenCalled();
	expect(encoder.dispose).toHaveBeenCalledOnce();
	expect(container.querySelector('[role="alert"]')).toBeNull();
});
it("allows reset after 120 seconds without progress when finalizing", async () => {
	encoder.outputState = "finalizing";
	await vi.advanceTimersByTimeAsync(119_000);
	expect(encoder.cancel).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(1000);
	vi.useRealTimers();
	await vi.waitFor(() =>
		expect(container.querySelector('[role="alert"]')?.textContent).toBe(
			"Your browser can't compress video on this device. Try the latest Chrome or Edge on a desktop computer.",
		),
	);
	expect(encoder.cancel).toHaveBeenCalledOnce();
	expect(encoder.dispose).toHaveBeenCalledOnce();
	expect(button("Reset")?.disabled).toBe(false);
});
