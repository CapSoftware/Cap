// @vitest-environment jsdom

import { MotionGlobalConfig } from "motion/react";
import { act, type ComponentProps, createElement, useRef } from "react";
import { createPortal } from "react-dom";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PlaybackProvider } from "@/app/s/[videoId]/_components/playback/PlaybackContext";
import TimelineView from "@/app/s/[videoId]/_components/timeline/TimelineView";
import type { CommentType } from "@/app/s/[videoId]/Share";

vi.mock("next/dynamic", () => ({
	default:
		() =>
		({ onClose }: { onClose: () => void }) =>
			createPortal(
				createElement("button", {
					type: "button",
					"data-mini-player": "",
					onClick: onClose,
				}),
				document.body,
			),
}));
vi.mock("@/app/s/[videoId]/_components/timeline/useFilmstripFrames", () => ({
	useFilmstripFrames: () => ({ frames: [], complete: true }),
}));
vi.mock("@/app/s/[videoId]/_components/timeline/useTimelineWaveform", () => ({
	useTimelineWaveform: () => null,
}));
vi.mock("@/app/s/[videoId]/_components/timeline/TimelineRail", () => ({
	TimelineRail: () => null,
}));
vi.mock("@/app/s/[videoId]/_components/timeline/TimelineHoverGhost", () => ({
	TimelineHoverGhost: () => null,
}));
vi.mock("@/app/s/[videoId]/_components/timeline/TimelineComposer", () => ({
	TimelineComposer: () => null,
}));

const comment = {
	id: "comment",
	videoId: "video",
	authorId: "author",
	authorName: "Ann",
	content: "",
	type: "video",
	timestamp: 30,
	parentCommentId: null,
	mediaKey: "comment.mp4",
	mediaDuration: 20,
	createdAt: new Date(),
	updatedAt: new Date(),
} as unknown as CommentType;

const Page = () => {
	const videoRef = useRef<HTMLVideoElement>(null);
	const stageRef = useRef<HTMLDivElement>(null);
	const props: ComponentProps<typeof PlaybackProvider> = {
		videoRef,
		stageRef,
		fallbackDuration: 60,
		children: [
			createElement("video", { key: "video", ref: videoRef }),
			createElement(TimelineView, {
				key: "timeline",
				comments: [comment],
				videoId: comment.videoId,
			}),
		],
	};
	return createElement(PlaybackProvider, props);
};

let root: Root;
const find = (selector: string) => {
	const element = document.querySelector<HTMLElement>(selector);
	if (!element) throw new Error(`${selector} is not on the page`);
	return element;
};
const pointer = (type: string, target: Element, relatedTarget: Element) =>
	act(async () => {
		target.dispatchEvent(
			new MouseEvent(type, { bubbles: true, relatedTarget }),
		);
		vi.runOnlyPendingTimers();
	});

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.useFakeTimers();
	MotionGlobalConfig.skipAnimations = true;
	vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1000);
	vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
	vi.spyOn(HTMLMediaElement.prototype, "pause").mockReturnValue();
	const container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await act(async () => root.render(createElement(Page)));
});

const openPlayer = async () => {
	await act(async () => find("[aria-label^='Play video comment']").click());
	await act(async () => find("[aria-label='Open in mini player']").click());
};
const hoverMarker = () =>
	pointer("pointerover", find("[data-comment-id]"), document.body);
const moveToPlayer = () =>
	pointer(
		"pointerout",
		find("[data-timeline-card]"),
		find("[data-mini-player]"),
	);

afterEach(async () => {
	await act(async () => root.unmount());
	document.body.replaceChildren();
	MotionGlobalConfig.skipAnimations = false;
	vi.restoreAllMocks();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

describe("a video comment opened from its timeline card", () => {
	it("stays open when the pointer moves from the card to the player", async () => {
		await hoverMarker();
		await openPlayer();
		await moveToPlayer();

		expect(document.querySelector("[data-mini-player]")).not.toBeNull();
	});

	it("takes a hovered card with it when it closes", async () => {
		await hoverMarker();
		await openPlayer();
		await moveToPlayer();
		await act(async () => find("[data-mini-player]").click());

		expect(document.querySelector("[data-timeline-card]")).toBeNull();
	});

	it("takes a hovered card with it when closed before the hover timer runs", async () => {
		await hoverMarker();
		await openPlayer();
		await act(async () => find("[data-mini-player]").click());

		expect(document.querySelector("[data-timeline-card]")).toBeNull();
	});

	it("leaves a card the viewer pinned open when it closes", async () => {
		await act(async () => find("[data-comment-id]").click());
		await openPlayer();
		await moveToPlayer();
		await act(async () => find("[data-mini-player]").click());

		expect(document.querySelector("[data-timeline-card]")).not.toBeNull();
	});

	it("keeps its keys away from the main video", async () => {
		await hoverMarker();
		await openPlayer();
		const main = find("video") as HTMLVideoElement;
		const keys = ["ArrowRight", " "].map(
			(key) =>
				new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }),
		);
		await act(async () => {
			for (const key of keys) find("[data-mini-player]").dispatchEvent(key);
		});

		expect(keys.map((key) => key.defaultPrevented)).toEqual([false, false]);
		expect(main.currentTime).toBe(0);
	});
});
