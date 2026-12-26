// @vitest-environment jsdom
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import type { FailedRecording } from "../shared/storage";

const state = vi.hoisted(() => ({
	root: undefined as Root | undefined,
	send: vi.fn(),
}));

vi.mock("react-dom/client", async (importOriginal) => {
	const actual = await importOriginal<typeof import("react-dom/client")>();
	return {
		...actual,
		createRoot: (container: HTMLElement) => {
			state.root = actual.createRoot(container);
			return state.root;
		},
	};
});

const recording: FailedRecording = {
	sessionId: "session-a",
	videoId: "video-a",
	userId: "user-a",
	apiOrigin: "https://cap.test",
	shareUrl: "https://cap.test/s/video-a",
	completionUncertain: true,
	mimeType: "video/webm",
	subpath: "raw-upload.webm",
	createdAt: 1,
	durationMs: 1000,
	width: 320,
	height: 180,
	fps: 30,
	totalBytes: 100,
	message: "Original upload may have finished.",
};

vi.mock("@cap/recorder-core", () => ({
	listHeldRecordingSpoolLocks: async () => new Set(),
	listRecordingSpoolSessions: async () => [
		{ sessionId: "session-a", chunkCount: 1, totalBytes: 100 },
	],
	recoverRecordingSpoolSession: vi.fn(),
}));
vi.mock("../shared/page-nav", () => ({ mountPageNav: vi.fn() }));
vi.mock("../shared/runtime", () => ({ sendServiceWorkerMessage: state.send }));
vi.mock("../shared/storage", async (importOriginal) => {
	const actual = await importOriginal<typeof import("../shared/storage")>();
	return {
		...actual,
		loadAuth: async () => null,
		loadSettings: async () => actual.defaultSettings,
		loadFailedRecordings: async () => [recording],
		loadSharedRecordingState: async () => null,
		loadCompletedSpoolIds: async () => new Set(),
	};
});

afterEach(async () => {
	await act(async () => state.root?.unmount());
	state.root = undefined;
	vi.unstubAllGlobals();
	document.body.innerHTML = "";
});

it("keeps the video link from a failed Settings retry status", async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal("chrome", {
		storage: { onChanged: { addListener: vi.fn(), removeListener: vi.fn() } },
	});
	state.send.mockImplementation(async (request: { type: string }) =>
		request.type === "retry-upload"
			? {
					ok: true,
					status: {
						phase: "error",
						message:
							"Open the video to verify the original upload processed before retrying again.",
						shareUrl: recording.shareUrl,
					},
				}
			: { ok: true },
	);
	document.body.innerHTML = '<div id="root"></div>';
	await act(async () => {
		await import("./main");
	});
	const retry = [...document.querySelectorAll("button")].find(
		(button) => button.textContent === "Retry upload",
	);
	expect(retry).toBeDefined();
	await act(async () => retry?.click());
	const notice = document.querySelector(".paper-pill.error");
	expect(notice?.textContent).toContain("Open the video");
	expect(notice?.querySelector("a")?.getAttribute("href")).toBe(
		recording.shareUrl,
	);
});
