// @vitest-environment jsdom

import {
	act,
	type ButtonHTMLAttributes,
	createElement,
	type PropsWithChildren,
} from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { VideoCompressor } from "@/components/tools/VideoCompressor";

const stateCalls = vi.hoisted(() => ({ updates: [] as unknown[] }));

vi.mock("react", async () => {
	const actual = await vi.importActual<typeof import("react")>("react");
	return {
		...actual,
		useState: ((initial?: unknown) => {
			const [value, setValue] = actual.useState(initial);
			const trackedSetter: typeof setValue = (next) => {
				stateCalls.updates.push(next);
				return setValue(next);
			};
			return [value, trackedSetter];
		}) as unknown as typeof actual.useState,
	};
});

vi.mock("@cap/ui", () => ({
	Button: (props: ButtonHTMLAttributes<HTMLButtonElement>) =>
		createElement("button", { ...props, type: "button" }),
}));
vi.mock("next/link", () => ({
	default: ({ children }: PropsWithChildren) => children,
}));
vi.mock("@/app/utils/analytics", () => ({ trackEvent: vi.fn() }));

const mocks = vi.hoisted(() => ({
	onProgressCallback: null as ((progress: number) => void) | null,
	executeStarted: null as (() => void) | null,
	finishExecute: null as (() => void) | null,
}));

vi.mock("@/lib/mp4-presentation", () => ({
	getMp4Trim: async () => undefined,
}));
vi.mock("mediabunny", () => ({
	ALL_FORMATS: [],
	BlobSource: class {},
	BufferTarget: class {
		buffer = new ArrayBuffer(8);
	},
	Input: class {
		async getPrimaryVideoTrack() {
			return {
				displayWidth: 1280,
				getColorSpace: async () => ({ matrix: "bt709" }),
				displayHeight: 720,
				computePacketStats: async () => ({ averagePacketRate: 30 }),
			};
		}
		async computeDuration() {
			return 10;
		}
		dispose() {}
	},
	Mp4OutputFormat: class {},
	Output: class {
		target = { buffer: new ArrayBuffer(8), on() {} };
	},
	canEncodeAudio: async () => true,
	canEncodeVideo: async () => true,
	Conversion: {
		async init() {
			return {
				isValid: true,
				discardedTracks: [],
				set onProgress(fn: (progress: number) => void) {
					mocks.onProgressCallback = fn;
				},
				execute() {
					mocks.executeStarted?.();
					return new Promise<void>((resolve) => {
						mocks.finishExecute = resolve;
					});
				},
				async cancel() {
					mocks.finishExecute?.();
				},
			};
		},
	},
}));

let root: Root;
let mounted: boolean;
let container: HTMLDivElement;

beforeEach(() => {
	stateCalls.updates = [];
	mocks.onProgressCallback = null;
	mocks.executeStarted = null;
	mocks.finishExecute = null;
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal("VideoDecoder", class {});
	vi.stubGlobal("VideoEncoder", class {});
	vi.stubGlobal("AudioDecoder", class {});
	vi.stubGlobal("AudioEncoder", class {});
	vi.spyOn(console, "error").mockImplementation(() => {});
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
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

describe("VideoCompressor", () => {
	it("drops late progress updates after unmount cancels compression", async () => {
		const started = Promise.withResolvers<void>();
		mocks.executeStarted = () => started.resolve();

		await act(async () => {
			root.render(createElement(VideoCompressor));
			mounted = true;
		});
		const input = container.querySelector(
			"input[type=file]",
		) as HTMLInputElement;
		Object.defineProperty(input, "files", {
			configurable: true,
			value: [new File(["mp4"], "vid.mp4", { type: "video/mp4" })],
		});
		await act(async () => {
			input.dispatchEvent(new Event("change", { bubbles: true }));
		});

		const compressButton = Array.from(
			container.querySelectorAll("button"),
		).find((el) => el.textContent?.includes("Compress"));
		expect(compressButton).toBeDefined();

		await act(async () => {
			compressButton?.click();
			await started.promise;
		});

		await act(async () => {
			root.unmount();
			mounted = false;
		});

		const updatesAfterUnmount = stateCalls.updates.length;
		mocks.onProgressCallback?.(0.75);
		expect(stateCalls.updates).toHaveLength(updatesAfterUnmount);
	});
});
