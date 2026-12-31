// @vitest-environment jsdom

import { act, createElement, createRef, useLayoutEffect } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	MediaPlayer,
	MediaPlayerPlaybackSpeedDial,
	MediaPlayerVideo,
} from "@/app/s/[videoId]/_components/video/media-player";
import { startAtSpeed } from "@/lib/playback-speed";

vi.mock("@cap/ui", () => ({}));

let videos = 0;
let videoId: string;
let video: HTMLVideoElement;

// What a browser does with the speed when an element loads another source.
const loadAgain = () => {
	video.playbackRate = video.defaultPlaybackRate;
};

beforeEach(() => {
	videoId = `video-${videos++}`;
	video = document.createElement("video");
});

afterEach(() => {
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

describe("the speed a film starts at", () => {
	it.each([1, 1.2, 1.5])("is %s, also when it is loaded again", (speed) => {
		startAtSpeed(video, videoId, speed);
		expect(video.playbackRate).toBe(speed);
		loadAgain();
		expect(video.playbackRate).toBe(speed);
	});

	it.each([1, 2])("gives way to %s chosen by the viewer", (chosen) => {
		startAtSpeed(video, videoId, 1.5);
		video.playbackRate = chosen;
		loadAgain();
		expect(video.playbackRate).toBe(chosen);

		startAtSpeed(video, videoId, 1.2);
		expect(video.playbackRate).toBe(chosen);

		video = document.createElement("video");
		startAtSpeed(video, videoId, 1.2);
		expect(video.playbackRate).toBe(chosen);
	});

	it("does not replace a speed the video already has", () => {
		video.playbackRate = 2;
		startAtSpeed(video, videoId, 1.5);
		expect(video.playbackRate).toBe(2);
	});

	it("follows a new default until the viewer chooses", () => {
		startAtSpeed(video, videoId, 1.2);
		startAtSpeed(video, videoId, 1.5);
		expect(video.playbackRate).toBe(1.5);

		video.playbackRate = 2;
		video.playbackRate = 1.5;
		video = document.createElement("video");
		startAtSpeed(video, videoId, 1);
		expect(video.playbackRate).toBe(1);
	});

	it("is the number on the dial", async () => {
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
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
		const ref = createRef<HTMLVideoElement>();
		const Player = () => {
			useLayoutEffect(() => {
				if (ref.current) startAtSpeed(ref.current, videoId, 1.5);
			}, []);
			return createElement(
				MediaPlayer,
				null,
				createElement(MediaPlayerVideo, { ref }),
				createElement(MediaPlayerPlaybackSpeedDial, { show: true }),
			);
		};
		const container = document.createElement("div");
		document.body.append(container);
		const root = createRoot(container);
		await act(async () => root.render(createElement(Player)));
		expect(ref.current?.playbackRate).toBe(1.5);
		expect(container.textContent).toContain("1.5");
		await act(async () => root.unmount());
		container.remove();
	});
});
