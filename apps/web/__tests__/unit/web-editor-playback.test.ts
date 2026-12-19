// @vitest-environment jsdom

import { act, createElement, type Ref } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { EditVideoClient } from "@/app/s/[videoId]/edit/EditVideoClient";
import * as timelineDrafts from "@/lib/video-edit-drafts";
import { createTimelineState, deleteTimelineRanges } from "@/lib/video-edits";

const renders = vi.hoisted(() => ({
	editor: vi.fn(),
	player: vi.fn(),
	sidebar: vi.fn(),
}));

vi.mock("next/navigation", () => ({
	useRouter: () => {
		renders.editor();
		return { push: vi.fn(), refresh: vi.fn() };
	},
}));
vi.mock("@/actions/videos/save-edits", () => ({
	saveVideoEdits: vi.fn(),
	restoreVideoToOriginal: vi.fn(),
}));
vi.mock("@cap/ui", () => ({
	Button: () => null,
	Dialog: () => null,
	DialogContent: () => null,
	DialogDescription: () => null,
	DialogFooter: () => null,
	DialogHeader: () => null,
	DialogTitle: () => null,
}));
vi.mock("@/app/s/[videoId]/_components/CapVideoPlayer", () => ({
	CapVideoPlayer: ({ videoRef }: { videoRef: Ref<HTMLVideoElement> }) => {
		renders.player();
		return createElement("video", { ref: videoRef });
	},
}));
vi.mock("@/app/s/[videoId]/_components/VideoDownloadMenu", () => ({
	VideoDownloadMenu: () => null,
}));
vi.mock("@/app/s/[videoId]/edit/TranscriptSidebar", () => ({
	TranscriptSidebar: () => {
		renders.sidebar();
		return null;
	},
}));

describe("web editor preview playback", () => {
	let root: Root;
	let container: HTMLDivElement;
	let video: HTMLVideoElement;
	let playing: boolean;
	let storage: timelineDrafts.TimelineDraftStorage;
	let frames: Map<number, FrameRequestCallback>;
	let nextFrameId: number;
	const resizeCreated = vi.fn();
	const resizeDisconnected = vi.fn();

	beforeEach(() => {
		vi.useFakeTimers();
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		vi.stubGlobal(
			"ResizeObserver",
			class {
				constructor() {
					resizeCreated();
				}
				observe() {}
				disconnect = resizeDisconnected;
			},
		);
		frames = new Map();
		nextFrameId = 0;
		vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
			const id = ++nextFrameId;
			frames.set(id, callback);
			return id;
		});
		vi.stubGlobal("cancelAnimationFrame", (id: number) => frames.delete(id));
		vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {
			playing = false;
		});
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		playing = false;
		const values = new Map<string, string>();
		storage = {
			getItem: (key) => values.get(key) ?? null,
			setItem: (key, value) => {
				values.set(key, value);
			},
			removeItem: (key) => {
				values.delete(key);
			},
		};
		vi.spyOn(timelineDrafts, "getTimelineDraftStorage").mockReturnValue(
			storage,
		);
	});

	afterEach(async () => {
		await act(async () => root.unmount());
		container.remove();
		vi.useRealTimers();
		vi.unstubAllGlobals();
	});

	async function mount(cutEnd: number, muted = false) {
		const videoId = "video-1";
		timelineDrafts.writeTimelineDraft(
			storage,
			timelineDrafts.getTimelineDraftKey(videoId),
			10,
			deleteTimelineRanges(createTimelineState(10), [
				{ start: 2, end: cutEnd },
			]),
		);
		await act(async () => {
			root.render(
				createElement(EditVideoClient, {
					video: {
						id: videoId as Parameters<typeof EditVideoClient>[0]["video"]["id"],
						name: "Recording",
						ownerId: "owner-1",
						duration: 10,
						width: 1920,
						height: 1080,
						transcriptionStatus: "COMPLETE",
					},
					hasExistingEdits: false,
				}),
			);
		});
		const element = container.querySelector("video");
		if (!element) throw new Error("Expected editor preview");
		video = element;
		video.muted = muted;
		Object.defineProperty(video, "paused", { get: () => !playing });
		playing = true;
		await act(async () => {
			video.dispatchEvent(new Event("play"));
		});
	}

	function flushFrame(time: number) {
		for (const [id, callback] of [...frames]) {
			if (frames.delete(id)) callback(time * 1000);
		}
	}

	async function advanceTo(time: number, trigger: "frame" | "timeupdate") {
		video.currentTime = time;
		await act(async () => {
			if (trigger === "timeupdate") {
				video.dispatchEvent(new Event("timeupdate"));
				return;
			}
			flushFrame(time);
		});
	}

	function getTimeline() {
		const trimStart = container.querySelector<HTMLButtonElement>(
			'[aria-label="Trim start"]',
		);
		const timeline = trimStart?.parentElement;
		const viewport = timeline?.parentElement;
		const overlay = container.querySelector<HTMLElement>(
			".will-change-transform",
		);
		const transport = container.querySelector(".tabular-nums > span");
		const deleteButton = Array.from(container.querySelectorAll("button")).find(
			(button) => button.textContent === "Delete",
		);
		if (
			!trimStart ||
			!timeline ||
			!viewport ||
			!overlay ||
			!transport ||
			!deleteButton
		) {
			throw new Error("Expected editor timeline controls");
		}
		vi.spyOn(timeline, "getBoundingClientRect").mockReturnValue(
			new DOMRect(0, 0, 800, 64),
		);
		Object.defineProperties(viewport, {
			scrollWidth: { value: 800 },
			clientWidth: { configurable: true, value: 800 },
		});
		return { trimStart, timeline, viewport, overlay, transport, deleteButton };
	}

	async function press(key: string, shiftKey = false) {
		await act(async () => {
			window.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey }));
		});
	}

	it("updates clocks and cursor without rendering the editor or rebinding listeners on each tick", async () => {
		await mount(4);
		const { timeline, viewport, overlay, transport, deleteButton } =
			getTimeline();
		await advanceTo(0, "frame");
		expect(renders.player).toHaveBeenCalled();
		expect(renders.sidebar).toHaveBeenCalled();
		expect(
			timeline
				.querySelector(".ring-blue-400")
				?.nextElementSibling?.getAttribute("aria-label"),
		).toBe("Trim start");
		expect(deleteButton.disabled).toBe(false);
		vi.clearAllMocks();
		const addWindow = vi.spyOn(window, "addEventListener");
		const removeWindow = vi.spyOn(window, "removeEventListener");
		const addViewport = vi.spyOn(viewport, "addEventListener");
		const removeViewport = vi.spyOn(viewport, "removeEventListener");

		await act(async () => {
			timeline.dispatchEvent(
				new MouseEvent("pointerdown", { bubbles: true, clientX: 10 }),
			);
		});
		for (let x = 11; x <= 130; x++) {
			await act(async () => {
				window.dispatchEvent(new MouseEvent("pointermove", { clientX: x }));
				flushFrame(x / 100);
			});
		}
		expect(video.currentTime).toBeCloseTo(1.3);
		expect(overlay.textContent).toBe("00:01.30");
		expect(transport.textContent).toBe("0:01");
		expect(overlay.style.transform).toBe(
			"translate3d(130px, 0, 0) translateX(-50%)",
		);
		await act(async () => {
			window.dispatchEvent(new MouseEvent("pointerup", { clientX: 135 }));
		});
		for (let tick = 136; tick <= 195; tick++) {
			await advanceTo(tick / 100, "timeupdate");
		}
		expect(overlay.textContent).toBe("00:01.95");
		expect(overlay.style.transform).toBe(
			"translate3d(195px, 0, 0) translateX(-50%)",
		);
		expect(renders.editor).not.toHaveBeenCalled();

		await advanceTo(5.25, "timeupdate");
		expect(renders.editor).toHaveBeenCalledOnce();
		expect(overlay.textContent).toBe("00:03.25");
		expect(transport.textContent).toBe("0:03");
		expect(overlay.style.transform).toBe(
			"translate3d(325px, 0, 0) translateX(-50%)",
		);
		expect(
			timeline
				.querySelector(".ring-blue-400")
				?.nextElementSibling?.getAttribute("aria-label"),
		).toBe("Trim clip start");
		expect(deleteButton.disabled).toBe(false);
		expect(renders.player).not.toHaveBeenCalled();
		expect(renders.sidebar).not.toHaveBeenCalled();
		expect(resizeCreated).not.toHaveBeenCalled();
		expect(resizeDisconnected).not.toHaveBeenCalled();
		for (const spy of [addWindow, removeWindow]) {
			expect(spy.mock.calls.map(([type]) => type)).not.toContain("keydown");
		}
		for (const spy of [addViewport, removeViewport]) {
			expect(spy.mock.calls.map(([type]) => type)).not.toContain("scroll");
		}
	});

	it("steps, splits, restores cuts and deletes the clip at the live playhead", async () => {
		await mount(4);
		const { timeline, overlay, transport, deleteButton } = getTimeline();
		const cuts = () =>
			timeline.querySelectorAll<HTMLButtonElement>('[aria-label="Remove cut"]');
		await advanceTo(4.1, "timeupdate");
		expect(overlay.textContent).toBe("00:02.10");
		await press("Backspace");
		expect(cuts()).toHaveLength(0);
		expect(deleteButton.disabled).toBe(true);
		expect(overlay.textContent).toBe("00:04.10");
		expect(transport.textContent).toBe("0:04");

		renders.editor.mockClear();
		await press("ArrowLeft");
		expect(video.currentTime).toBeCloseTo(4);
		await press("ArrowRight", true);
		expect(video.currentTime).toBeCloseTo(5);
		expect(renders.editor).not.toHaveBeenCalled();
		await press("s");
		expect(cuts()).toHaveLength(1);
		expect(cuts()[0]?.style.left).toBe("50%");
		expect(deleteButton.disabled).toBe(false);
		await press("ArrowRight");
		await press("Backspace");
		expect(cuts()).toHaveLength(0);
		expect(deleteButton.disabled).toBe(true);

		await advanceTo(6, "timeupdate");
		await press("s");
		await advanceTo(8, "timeupdate");
		await press("Backspace");
		expect(cuts()).toHaveLength(0);
		expect(deleteButton.disabled).toBe(true);
		expect(transport.parentElement?.lastElementChild?.textContent).toBe("0:06");
		expect(timeline.querySelector(".ring-blue-400")).toBeNull();
	});

	it("follows playback when zoomed and respects manual scrolling", async () => {
		await mount(4);
		const { viewport, overlay } = getTimeline();
		Object.defineProperty(viewport, "clientWidth", { value: 400 });
		const scrollTo = vi.fn();
		viewport.scrollTo = scrollTo;
		await advanceTo(7, "timeupdate");
		expect(scrollTo).not.toHaveBeenCalled();
		await press("+");
		expect(scrollTo).toHaveBeenLastCalledWith({ left: 300, behavior: "auto" });
		await advanceTo(7.5, "timeupdate");
		expect(scrollTo).toHaveBeenLastCalledWith({ left: 350, behavior: "auto" });
		await act(async () => {
			playing = false;
			video.dispatchEvent(new Event("pause"));
		});
		expect(scrollTo).toHaveBeenLastCalledWith({
			left: 350,
			behavior: "smooth",
		});

		await act(async () => flushFrame(7.5));
		scrollTo.mockClear();
		await act(async () => {
			viewport.scrollLeft = 100;
			viewport.dispatchEvent(new Event("scroll"));
			flushFrame(7.5);
		});
		expect(scrollTo).not.toHaveBeenCalled();
		expect(overlay.style.transform).toBe(
			"translate3d(450px, 0, 0) translateX(-50%)",
		);
	});

	it("holds the cursor at the committed position while previewing a trim past it", async () => {
		await mount(4);
		const { trimStart, overlay } = getTimeline();
		await advanceTo(1, "timeupdate");
		await act(async () => {
			trimStart.dispatchEvent(
				new MouseEvent("pointerdown", { bubbles: true, clientX: 150 }),
			);
		});
		await act(async () => {
			flushFrame(1.5);
			video.dispatchEvent(new Event("seeking"));
		});
		expect(video.currentTime).toBe(1.5);
		expect(overlay.style.transform).toBe(
			"translate3d(100px, 0, 0) translateX(-50%)",
		);
		expect(overlay.textContent).toBe("00:00.00");
		await act(async () => {
			window.dispatchEvent(new MouseEvent("pointerup", { clientX: 150 }));
		});
		expect(overlay.style.transform).toBe(
			"translate3d(150px, 0, 0) translateX(-50%)",
		);
	});

	it.each(["frame", "timeupdate"] as const)(
		"restores audio after a short cut using %s updates",
		async (trigger) => {
			await mount(2.06);
			await advanceTo(1.98, trigger);
			expect(video.muted).toBe(true);

			await advanceTo(2.04, trigger);
			expect(video.muted).toBe(true);
			await advanceTo(2.07, trigger);
			expect(video.muted).toBe(false);
			await advanceTo(3, trigger);
			expect(video.currentTime).toBe(3);
			expect(video.muted).toBe(false);
			expect(playing).toBe(true);
		},
	);

	it.each([false, true])(
		"restores the prior mute setting %s after skipping a long cut",
		async (muted) => {
			await mount(5, muted);
			await advanceTo(1.98, "frame");
			await advanceTo(2.04, "frame");
			expect(video.currentTime).toBe(5);
			await act(async () => {
				video.dispatchEvent(new Event("seeked"));
			});
			expect(video.muted).toBe(muted);
		},
	);

	it("keeps audio muted while the cut seek is still pending", async () => {
		await mount(2.06);
		await advanceTo(1.98, "frame");
		await advanceTo(2.04, "frame");
		Object.defineProperty(video, "seeking", { value: true });
		await advanceTo(2.06, "frame");
		expect(video.muted).toBe(true);
	});

	it("restores audio when a delayed frame lands beyond the cut", async () => {
		await mount(2.06);
		await advanceTo(1.98, "frame");
		expect(video.muted).toBe(true);
		await advanceTo(2.08, "frame");
		expect(video.currentTime).toBe(2.08);
		expect(video.muted).toBe(false);
	});
});
