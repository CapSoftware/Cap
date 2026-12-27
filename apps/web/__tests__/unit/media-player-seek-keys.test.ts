// @vitest-environment jsdom

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	MediaPlayer,
	MediaPlayerControls,
	MediaPlayerSeek,
	MediaPlayerVideo,
	MediaPlayerVolume,
} from "@/app/s/[videoId]/_components/video/media-player";

vi.mock("@cap/ui", () => ({}));

let root: Root;
let container: HTMLDivElement;
let currentTime: number;
let frames: Map<number, FrameRequestCallback>;

const render = (disabled = false) =>
	act(async () =>
		root.render(
			createElement(
				MediaPlayer,
				{ autoHide: true, disabled },
				createElement(MediaPlayerVideo),
				createElement(
					MediaPlayerControls,
					null,
					createElement(MediaPlayerSeek),
					createElement(MediaPlayerVolume),
				),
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
	frames = new Map();
	let frameId = 0;
	vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
		frames.set(++frameId, callback);
		return frameId;
	});
	vi.stubGlobal("cancelAnimationFrame", (id: number) => frames.delete(id));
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
	vi.useRealTimers();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

const runFrames = () =>
	act(async () => {
		const waiting = [...frames.values()];
		frames.clear();
		for (const frame of waiting) frame(0);
	});

const pressOnSeekBar = (key: string, slider = "seek") =>
	act(async () => {
		const thumb = container.querySelector<HTMLElement>(
			`[data-slot="media-player-${slider}"] [role="slider"]`,
		);
		thumb?.focus();
		thumb?.dispatchEvent(
			new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }),
		);
	});

const pointerOn = (slider: string) => {
	const bar = container.querySelector<HTMLElement>(
		`[data-slot="media-player-${slider}"]`,
	);
	if (!bar) throw new Error(`No ${slider} bar`);
	bar.setPointerCapture = () => {};
	bar.hasPointerCapture = () => true;
	bar.releasePointerCapture = () => {};
	bar.getBoundingClientRect = () => new DOMRect(0, 0, 120, 10);
	return (type: string, clientX = 0, pointerId = 1) =>
		act(async () => {
			const event = new MouseEvent(type, { bubbles: true, clientX });
			bar.dispatchEvent(Object.assign(event, { pointerId }));
		});
};

const playWithHiddenControls = async () => {
	vi.useFakeTimers();
	vi.spyOn(HTMLMediaElement.prototype, "paused", "get").mockReturnValue(false);
	await act(async () => {
		container.querySelector("video")?.dispatchEvent(new Event("playing"));
	});
	const controls = container.querySelector(
		'[data-slot="media-player-controls"]',
	);
	await act(async () => vi.advanceTimersByTime(3000));
	expect(controls?.hasAttribute("data-visible")).toBe(false);
	return () => controls?.hasAttribute("data-visible");
};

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
		await runFrames();
		expect(requested.at(-1)).toBe(0);
	});

	it("drops a dragged jump that is still waiting", async () => {
		const point = pointerOn("seek");
		await point("pointerdown", 90);
		expect(frames.size).toBeGreaterThan(0);

		await pressOnSeekBar("ArrowLeft");
		await runFrames();
		expect(currentTime).toBe(55);
	});

	it.each([
		["Home", "seek"],
		["End", "seek"],
		["PageDown", "seek"],
		["ArrowLeft", "volume"],
		["Home", "volume"],
	])("hides the controls again after %s on the %s bar", async (key, slider) => {
		const controlsShown = await playWithHiddenControls();

		await pressOnSeekBar(key, slider);
		expect(controlsShown()).toBe(true);
		await act(async () => vi.advanceTimersByTime(3000));
		expect(controlsShown()).toBe(false);
	});

	it.each([
		["seek", 60],
		["volume", 120],
	])("ends a drag on the %s bar without a new value", async (slider, start) => {
		const controlsShown = await playWithHiddenControls();
		const point = pointerOn(slider);
		await point("pointerdown", start);
		await point("pointermove", 90);
		await act(async () => vi.advanceTimersByTime(3000));
		expect(controlsShown()).toBe(true);

		await point("pointermove", start);
		await point("pointerup", start);
		await point("lostpointercapture");
		await act(async () => vi.advanceTimersByTime(3000));
		expect(controlsShown()).toBe(false);
	});

	it.each(["seek", "volume"])(
		"ends a drag on the %s bar when the touch is cancelled",
		async (slider) => {
			const controlsShown = await playWithHiddenControls();
			const point = pointerOn(slider);
			await point("pointerdown", 90);
			await act(async () => vi.advanceTimersByTime(3000));
			expect(controlsShown()).toBe(true);

			await point("pointercancel");
			await point("lostpointercapture");
			await act(async () => vi.advanceTimersByTime(3000));
			expect(controlsShown()).toBe(false);
		},
	);

	it.each(["seek", "volume"])(
		"ends a drag on the %s bar if only the release arrives",
		async (slider) => {
			const controlsShown = await playWithHiddenControls();
			const point = pointerOn(slider);
			await point("pointerdown", 90);
			await point("pointerup", 90);

			await pressOnSeekBar("Home", slider);
			expect(controlsShown()).toBe(true);
			await act(async () => vi.advanceTimersByTime(3000));
			expect(controlsShown()).toBe(false);
		},
	);

	it("keeps scrubbing with the second finger when the first one lifts", async () => {
		const point = pointerOn("seek");
		await point("pointerdown", 30, 1);
		await point("pointerdown", 40, 2);
		await point("pointerup", 40, 1);
		await point("lostpointercapture", 0, 1);

		await point("pointermove", 90, 2);
		await runFrames();
		expect(currentTime).toBe(90);
	});

	it("keeps the controls during a held seek when the volume bar is tapped", async () => {
		const controlsShown = await playWithHiddenControls();
		await pointerOn("seek")("pointerdown", 90, 1);
		const volume = pointerOn("volume");
		await volume("pointerdown", 120, 2);
		await volume("pointerup", 120, 2);
		await volume("lostpointercapture", 0, 2);

		await act(async () => vi.advanceTimersByTime(3000));
		expect(controlsShown()).toBe(true);
	});

	it("keeps the thumb on the video when a source reload undoes a skip", async () => {
		await pressOnSeekBar("ArrowRight");
		await act(async () => {
			const video = container.querySelector("video");
			if (video) video.currentTime = 60;
		});

		const thumb = container.querySelector(
			'[data-slot="media-player-seek"] [role="slider"]',
		);
		expect(thumb?.getAttribute("aria-valuenow")).toBe("60");
	});
});
