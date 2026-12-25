// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { CameraRecorderPanel } from "@/app/s/[videoId]/_components/timeline/recording/CameraRecorderPanel";

const recorder = vi.hoisted(() => ({
	phase: "idle",
	error: null as string | null,
	openCamera: vi.fn(),
	startCameraRecording: vi.fn(),
}));
vi.mock("@/app/s/[videoId]/_components/timeline/recording/DevicePill", () => ({
	DevicePill: () => null,
}));
vi.mock(
	"@/app/s/[videoId]/_components/timeline/recording/MicMuteButton",
	() => ({ MicMuteButton: () => null }),
);
vi.mock(
	"@/app/s/[videoId]/_components/timeline/recording/useCommentRecorder",
	() => ({ useCommentRecorder: () => recorder }),
);
vi.mock(
	"@/app/s/[videoId]/_components/timeline/recording/useCommentMediaDevices",
	() => ({
		useCommentMediaDevices: () => ({ cameras: [], mics: [] }),
	}),
);

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

it("opens the camera again after an error", async () => {
	vi.useFakeTimers();
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	const container = document.createElement("div");
	const root = createRoot(container);
	const button = (label: string) =>
		[...container.querySelectorAll("button")].find(
			(item) => item.textContent === label,
		);
	const render = () =>
		act(async () => {
			root.render(
				createElement(CameraRecorderPanel, {
					timestamp: 0,
					onFinish: vi.fn(),
					onCancel: vi.fn(),
				}),
			);
		});
	await render();
	await act(async () => vi.runAllTimers());
	expect(recorder.openCamera).toHaveBeenCalledTimes(1);
	expect(button("Start")?.disabled).toBe(true);

	recorder.error = "Recording stopped unexpectedly. Please try again.";
	await render();
	await act(async () => button("Try again")?.click());
	expect(recorder.openCamera).toHaveBeenCalledTimes(2);

	recorder.error = null;
	recorder.phase = "ready";
	await render();
	expect(button("Start")?.disabled).toBe(false);
	await act(async () => root.unmount());
});
