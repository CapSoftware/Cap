// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	MediaPlayer,
	MediaPlayerSeek,
	MediaPlayerVideo,
} from "@/app/s/[videoId]/_components/video/media-player";

vi.mock("@cap/ui", () => ({}));

let root: Root;
let container: HTMLDivElement;
let currentTime: number;

const render = (disabled = false) =>
	act(async () =>
		root.render(
			createElement(
				MediaPlayer,
				{ disabled },
				createElement(MediaPlayerVideo),
				createElement(MediaPlayerSeek),
			),
		),
	);

beforeEach(async () => {
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal(
		"ResizeObserver",
		class {
			observe() {}
			unobserve() {}
			disconnect() {}
		},
	);
	const media = HTMLMediaElement.prototype;
	vi.spyOn(
		media as HTMLMediaElement & { audioTracks: unknown },
		"audioTracks",
		"get",
	).mockReturnValue(undefined);
	vi.spyOn(media, "textTracks", "get").mockReturnValue(
		Object.assign(new EventTarget(), {
			length: 0,
			[Symbol.iterator]: () => ([] as TextTrack[])[Symbol.iterator](),
		}) as unknown as TextTrackList,
	);
	vi.spyOn(media, "duration", "get").mockReturnValue(120);
	vi.spyOn(media, "readyState", "get").mockReturnValue(4);
	vi.spyOn(media, "seekable", "get").mockReturnValue({
		length: 1,
		start: () => 0,
		end: () => 120,
	});
	currentTime = 60;
	vi.spyOn(media, "currentTime", "get").mockImplementation(() => currentTime);
	vi.spyOn(media, "currentTime", "set").mockImplementation(function (
		this: HTMLMediaElement,
		time: number,
	) {
		currentTime = time;
		this.dispatchEvent(new Event("timeupdate"));
	});

	container = document.createElement("div");
	document.body.append(container);
	root = createRoot(container);
	await render();
	await act(async () => {
		const video = container.querySelector("video");
		for (const type of ["loadedmetadata", "durationchange", "timeupdate"]) {
			video?.dispatchEvent(new Event(type));
		}
	});
});

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

const pressOnSeekBar = (key: string) =>
	act(async () => {
		const thumb = container.querySelector<HTMLElement>('[role="slider"]');
		thumb?.focus();
		thumb?.dispatchEvent(
			new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }),
		);
	});

describe("arrow keys while the seek bar has focus", () => {
	it("skips by the player's usual five seconds and stops at both ends", async () => {
		await pressOnSeekBar("ArrowRight");
		expect(currentTime).toBe(65);
		await pressOnSeekBar("ArrowLeft");
		expect(currentTime).toBe(60);

		await pressOnSeekBar("End");
		await pressOnSeekBar("ArrowRight");
		expect(currentTime).toBe(120);
		await pressOnSeekBar("Home");
		await pressOnSeekBar("ArrowLeft");
		expect(currentTime).toBe(0);
	});

	it("does nothing once the player is disabled", async () => {
		await pressOnSeekBar("ArrowRight");
		await render(true);
		await pressOnSeekBar("ArrowRight");
		expect(currentTime).toBe(65);
	});

	it("goes back to the start when a jump is still waiting", async () => {
		await pressOnSeekBar("Home");
		const requested: number[] = [];
		vi.spyOn(
			HTMLMediaElement.prototype,
			"currentTime",
			"set",
		).mockImplementation((time) => {
			requested.push(time);
		});
		await pressOnSeekBar("End");
		await pressOnSeekBar("ArrowLeft");
		expect(requested.at(-1)).toBe(0);
	});

	it("keeps the thumb on the video when a source reload undoes a skip", async () => {
		await pressOnSeekBar("ArrowRight");
		await act(async () => {
			const video = container.querySelector("video");
			if (video) video.currentTime = 60;
		});

		const thumb = container.querySelector('[role="slider"]');
		expect(thumb?.getAttribute("aria-valuenow")).toBe("60");
	});
});
