// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PlaybackProvider } from "@/app/s/[videoId]/_components/playback/PlaybackContext";
import {
	ReactionLayer,
	type ReplayReaction,
} from "@/app/s/[videoId]/_components/reactions/ReactionLayer";
import { emitReaction } from "@/app/s/[videoId]/_components/reactions/reaction-bus";

let root: Root;
let container: HTMLDivElement;
let video: HTMLVideoElement;

const old = new Date("2026-10-25T12:00:00Z");
const reaction = (
	id: string,
	timestamp: number,
	emoji = "🎉",
): ReplayReaction => ({
	id,
	emoji,
	timestamp,
	name: "Sofia Alvarez",
	createdAt: old,
});

beforeEach(() => {
	vi.useFakeTimers();
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	container = document.createElement("div");
	video = document.createElement("video");
	document.body.append(video, container);
	root = createRoot(container);
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	video.remove();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

async function render(reactions: ReplayReaction[]) {
	await act(async () => {
		const props = {
			videoRef: { current: video },
			stageRef: { current: null },
			children: createElement(ReactionLayer, { reactions }),
		};
		root.render(createElement(PlaybackProvider, props));
	});
}

async function playFrom(start: number, to: number) {
	video.currentTime = start;
	await act(async () => {
		video.dispatchEvent(new Event("play"));
	});
	video.currentTime = to;
	await act(async () => {
		vi.advanceTimersByTime(260);
	});
}

const floats = () =>
	Array.from(container.querySelectorAll("span"), (span) => span.textContent);

describe("share reaction layer", () => {
	it("replays a reaction left at the very start once playback begins", async () => {
		await render([reaction("start", 0)]);
		await playFrom(0, 0.25);
		expect(floats()).toEqual(["🎉", "Sofia"]);
	});

	it("replays reactions the playhead crosses and skips ones behind it", async () => {
		await render([reaction("behind", 2, "👀"), reaction("ahead", 5.1, "🙌")]);
		await playFrom(5, 5.25);
		expect(floats()).toEqual(["🙌", "Sofia"]);
	});

	it("does not replay across a seek", async () => {
		await render([reaction("skipped", 20)]);
		await playFrom(1, 30);
		expect(floats()).toEqual([]);
	});

	it("shows your own tap straight away", async () => {
		await render([]);
		await act(async () => {
			emitReaction({ emoji: "😍", name: "You" });
		});
		expect(floats()).toEqual(["😍", "You"]);
	});
});
