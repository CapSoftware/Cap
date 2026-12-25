// @vitest-environment jsdom

import type { Video } from "@cap/web-domain";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	getEditTranscript: vi.fn(),
	toast: { error: vi.fn(), info: vi.fn(), success: vi.fn() },
}));
vi.mock("@/actions/videos/get-edit-transcript", () => ({
	getEditTranscript: mocks.getEditTranscript,
	requestEditTranscript: vi.fn(),
}));
vi.mock("@/components/lazy-toast", () => ({ toast: mocks.toast }));
vi.mock("@/app/s/[videoId]/edit/use-active-transcript-word-index", () => ({
	useActiveTranscriptWordIndex: () => -1,
}));
vi.mock("@virtual-grid/react", () => ({
	useVirtualizer: () => ({
		getTotalSize: () => 0,
		getVirtualItems: () => [],
		measureElement: vi.fn(),
		scrollToIndex: vi.fn(),
	}),
}));

import { TranscriptSidebar } from "@/app/s/[videoId]/edit/TranscriptSidebar";

const word = (id: string, text: string, startMs: number, endMs: number) => ({
	id,
	text,
	startMs,
	endMs,
	confidence: 1,
	speaker: null,
	channel: null,
});

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	mocks.getEditTranscript.mockResolvedValue({
		status: "ready",
		transcript: {
			version: 3,
			speechModelUsed: "fixture",
			durationMs: 5_000,
			languageCode: "en",
			words: [
				word("word-0", "um", 1_000, 1_400),
				word("word-1", "Kept", 2_000, 2_400),
				word("word-2", "uh", 3_000, 3_400),
			],
		},
	});
	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
});
afterEach(() => {
	act(() => root.unmount());
	container.remove();
	vi.unstubAllGlobals();
	vi.clearAllMocks();
});

async function removeFillers(
	keepRangesAfter: { start: number; end: number }[],
) {
	await act(async () => {
		root.render(
			createElement(TranscriptSidebar, {
				videoId: "video-id" as Video.VideoId,
				videoRef: { current: document.createElement("video") },
				keepRanges: [{ start: 0, end: 5 }],
				onDeleteRanges: () => keepRangesAfter,
			}),
		);
	});
	const button = [...container.querySelectorAll("button")].find((element) =>
		element.textContent?.includes("Remove fillers"),
	);
	if (!button) throw new Error("Remove fillers button missing");
	await act(async () => button.click());
}

describe("removing filler words", () => {
	it("counts every filler that was cut", async () => {
		await removeFillers([
			{ start: 0, end: 0.92 },
			{ start: 1.48, end: 2.92 },
			{ start: 3.48, end: 5 },
		]);
		expect(mocks.toast.success).toHaveBeenCalledWith("Removed 2 fillers.");
	});

	it("does not count a filler that is still in the video", async () => {
		await removeFillers([
			{ start: 0, end: 0.92 },
			{ start: 1.48, end: 5 },
		]);
		expect(mocks.toast.info).toHaveBeenCalledWith(
			"Removed 1 fillers and skipped 1 unsafe cuts.",
		);
	});

	it("says so when nothing was cut", async () => {
		await removeFillers([{ start: 0, end: 5 }]);
		expect(mocks.toast.error).toHaveBeenCalledWith(
			"No filler words could be removed.",
		);
		expect(mocks.toast.success).not.toHaveBeenCalled();
	});
});
