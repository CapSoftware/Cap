// @vitest-environment jsdom

import type { Video } from "@cap/web-domain";
import { act, createElement, type RefObject } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	getEditTranscript: vi.fn(),
	onDeleteRanges: vi.fn(),
}));

vi.mock("@/actions/videos/get-edit-transcript", () => ({
	getEditTranscript: mocks.getEditTranscript,
	requestEditTranscript: vi.fn(),
}));

vi.mock("@/app/s/[videoId]/edit/use-active-transcript-word-index", () => ({
	useActiveTranscriptWordIndex: () => -1,
}));

vi.mock("@virtual-grid/react", () => ({
	useVirtualizer: ({ count }: { count: number }) => ({
		getTotalSize: () => count * 100,
		getVirtualItems: () =>
			Array.from({ length: count }, (_, index) => ({
				index,
				key: index,
				start: index * 100,
			})),
		measureElement: vi.fn(),
		scrollToIndex: vi.fn(),
	}),
}));

import { TranscriptSidebar } from "@/app/s/[videoId]/edit/TranscriptSidebar";

const videoId = "video-id" as Video.VideoId;
const transcript = {
	version: 3 as const,
	speechModelUsed: "fixture",
	durationMs: 6_000,
	languageCode: "en",
	words: [
		{
			id: "word-0",
			text: "Hello",
			startMs: 500,
			endMs: 900,
			confidence: 1,
			speaker: null,
			channel: null,
		},
		{
			id: "word-1",
			text: "filler",
			startMs: 1_500,
			endMs: 2_000,
			confidence: 1,
			speaker: null,
			channel: null,
		},
		{
			id: "word-2",
			text: "world",
			startMs: 3_000,
			endMs: 3_500,
			confidence: 1,
			speaker: null,
			channel: null,
		},
	],
};

let container: HTMLDivElement;
let root: Root;
let editorKeydown: ReturnType<typeof vi.fn<(event: KeyboardEvent) => void>>;

async function selectMiddleWord() {
	const wordButton = container.querySelector<HTMLButtonElement>(
		'[data-word-index="1"]',
	);
	if (!wordButton) throw new Error("Word button missing");
	await act(async () => {
		wordButton.dispatchEvent(
			new MouseEvent("pointerdown", { bubbles: true, button: 0 }),
		);
	});
	expect(container.textContent).toContain("Delete 1 word");
}

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
		callback(0);
		return 1;
	});
	HTMLElement.prototype.scrollIntoView = vi.fn();
	mocks.getEditTranscript.mockResolvedValue({ status: "ready", transcript });
	mocks.onDeleteRanges.mockReset();

	editorKeydown = vi.fn<(event: KeyboardEvent) => void>();
	window.addEventListener("keydown", editorKeydown);

	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	const video = document.createElement("video");
	const videoRef: RefObject<HTMLVideoElement | null> = { current: video };

	await act(async () => {
		root.render(
			createElement(TranscriptSidebar, {
				videoId,
				videoRef,
				keepRanges: [{ start: 0, end: 6 }],
				onDeleteRanges: mocks.onDeleteRanges,
			}),
		);
	});
	expect(container.querySelector('[data-word-index="1"]')).not.toBeNull();
});

afterEach(async () => {
	window.removeEventListener("keydown", editorKeydown);
	await act(async () => root.unmount());
	container.remove();
	document.body.innerHTML = "";
	vi.unstubAllGlobals();
	vi.clearAllMocks();
});

describe("transcript selection keyboard shortcuts", () => {
	it("deletes selected words on Backspace from a focused word button, external control, or document.body without firing the editor listener", async () => {
		await selectMiddleWord();

		const wordButton = container.querySelector<HTMLButtonElement>(
			'[data-word-index="1"]',
		);
		if (!wordButton) throw new Error("Word button missing");
		wordButton.focus();

		await act(async () => {
			wordButton.dispatchEvent(
				new KeyboardEvent("keydown", {
					bubbles: true,
					cancelable: true,
					key: "Backspace",
				}),
			);
		});

		expect(mocks.onDeleteRanges).toHaveBeenCalledTimes(1);
		expect(editorKeydown).not.toHaveBeenCalled();

		await selectMiddleWord();

		const playButton = document.createElement("button");
		playButton.textContent = "Play";
		document.body.append(playButton);
		playButton.focus();

		await act(async () => {
			playButton.dispatchEvent(
				new KeyboardEvent("keydown", {
					bubbles: true,
					cancelable: true,
					key: "Backspace",
				}),
			);
		});

		expect(mocks.onDeleteRanges).toHaveBeenCalledTimes(2);
		expect(editorKeydown).not.toHaveBeenCalled();

		await selectMiddleWord();
		playButton.blur();
		expect(document.activeElement).toBe(document.body);

		await act(async () => {
			document.body.dispatchEvent(
				new KeyboardEvent("keydown", {
					bubbles: true,
					cancelable: true,
					key: "Delete",
				}),
			);
		});

		expect(mocks.onDeleteRanges).toHaveBeenCalledTimes(3);
		expect(editorKeydown).not.toHaveBeenCalled();
	});

	it("clears the selection on Escape even when focus is outside the sidebar", async () => {
		await selectMiddleWord();

		await act(async () => {
			document.body.dispatchEvent(
				new KeyboardEvent("keydown", {
					bubbles: true,
					cancelable: true,
					key: "Escape",
				}),
			);
		});

		expect(container.textContent).not.toContain("Delete 1 word");
		expect(editorKeydown).not.toHaveBeenCalled();
	});

	it("does not intercept Backspace in inputs or while a modal dialog is open", async () => {
		await selectMiddleWord();

		const searchInput = container.querySelector<HTMLInputElement>(
			'input[placeholder="Search transcript"]',
		);
		if (!searchInput) throw new Error("Search input missing");
		searchInput.focus();

		await act(async () => {
			searchInput.dispatchEvent(
				new KeyboardEvent("keydown", {
					bubbles: true,
					cancelable: true,
					key: "Backspace",
				}),
			);
		});
		expect(mocks.onDeleteRanges).not.toHaveBeenCalled();

		const dialog = document.createElement("div");
		dialog.setAttribute("role", "dialog");
		document.body.append(dialog);
		searchInput.blur();

		await act(async () => {
			document.body.dispatchEvent(
				new KeyboardEvent("keydown", {
					bubbles: true,
					cancelable: true,
					key: "Backspace",
				}),
			);
		});
		expect(mocks.onDeleteRanges).not.toHaveBeenCalled();
	});

	it("clears the selection when clearSelectionKey increments and ignores shortcuts while disabled", async () => {
		const video = document.createElement("video");
		const videoRef: RefObject<HTMLVideoElement | null> = { current: video };

		await selectMiddleWord();
		await act(async () => {
			root.render(
				createElement(TranscriptSidebar, {
					videoId,
					videoRef,
					keepRanges: [{ start: 0, end: 6 }],
					onDeleteRanges: mocks.onDeleteRanges,
					clearSelectionKey: 1,
				}),
			);
		});
		expect(container.textContent).not.toContain("Delete 1 word");

		await act(async () => {
			document.body.dispatchEvent(
				new KeyboardEvent("keydown", {
					bubbles: true,
					cancelable: true,
					key: "Backspace",
				}),
			);
		});
		expect(mocks.onDeleteRanges).not.toHaveBeenCalled();
		expect(editorKeydown).toHaveBeenCalledTimes(1);

		await selectMiddleWord();
		await act(async () => {
			root.render(
				createElement(TranscriptSidebar, {
					videoId,
					videoRef,
					keepRanges: [{ start: 0, end: 6 }],
					onDeleteRanges: mocks.onDeleteRanges,
					clearSelectionKey: 1,
					disabled: true,
				}),
			);
		});

		await act(async () => {
			document.body.dispatchEvent(
				new KeyboardEvent("keydown", {
					bubbles: true,
					cancelable: true,
					key: "Backspace",
				}),
			);
		});
		expect(mocks.onDeleteRanges).not.toHaveBeenCalled();
		expect(container.textContent).toContain("Delete 1 word");
	});
});
