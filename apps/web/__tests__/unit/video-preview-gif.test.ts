// @vitest-environment jsdom

import { act, type ComponentProps, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { VideoPreviewGif } from "@/app/s/[videoId]/_components/VideoPreviewGif";

vi.mock("next/image", () => ({
	default: ({
		fill: _fill,
		unoptimized: _unoptimized,
		...props
	}: ComponentProps<"img"> & { fill?: boolean; unoptimized?: boolean }) =>
		createElement("img", props),
}));

type PreviewProps = ComponentProps<typeof VideoPreviewGif>;

const videoId = "0123456789abcde" as PreviewProps["videoId"];

describe("share video preview startup", () => {
	let container: HTMLDivElement;
	let root: Root;
	let video: HTMLVideoElement;

	const videoState = (state: {
		readyState?: number;
		networkState?: number;
	}) => {
		for (const [name, value] of Object.entries(state))
			Object.defineProperty(video, name, { value, configurable: true });
	};

	beforeEach(() => {
		video = document.createElement("video");
		videoState({
			readyState: HTMLMediaElement.HAVE_METADATA,
			networkState: HTMLMediaElement.NETWORK_LOADING,
		});
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
	});

	afterEach(async () => {
		await act(async () => root.unmount());
		container.remove();
		vi.unstubAllGlobals();
	});

	const render = (props: Partial<PreviewProps> = {}) =>
		act(async () => {
			root.render(
				createElement(VideoPreviewGif, {
					videoId,
					videoRef: { current: video },
					visible: false,
					preload: true,
					...props,
				}),
			);
		});

	it("leaves the GIF out of the server HTML", () => {
		const html = renderToStaticMarkup(
			createElement(VideoPreviewGif, {
				videoId,
				videoRef: { current: null },
				visible: false,
				preload: true,
			}),
		);
		expect(html).toBe("");
	});

	it.each(["loadeddata", "canplay", "suspend"])(
		"fetches the GIF after the video's own %s",
		async (event) => {
			await render({ visible: true });
			expect(container.querySelector("img")).toBeNull();
			await act(async () => {
				document.body.append(document.createElement("video"));
				document.querySelector("video")?.dispatchEvent(new Event(event));
			});
			expect(container.querySelector("img")).toBeNull();
			await act(async () => video.dispatchEvent(new Event(event)));
			const image = container.querySelector("img");
			expect(image?.src).toContain(
				"/api/video/preview?videoId=0123456789abcde",
			);
			expect(image?.getAttribute("fetchpriority")).toBe("low");
			expect(image?.className).toContain("opacity-0");
			await act(async () => image?.dispatchEvent(new Event("load")));
			expect(image?.className).toContain("opacity-100");
			document.querySelector("video")?.remove();
		},
	);

	it("keeps the loaded GIF while the video source is refreshed", async () => {
		videoState({ readyState: HTMLMediaElement.HAVE_CURRENT_DATA });
		await render({ visible: true });
		const image = container.querySelector("img");
		await act(async () => image?.dispatchEvent(new Event("load")));
		await render({ visible: false });
		expect(container.querySelector("img")).toBe(image);
		expect(image?.className).toContain("opacity-0");
		await render({ visible: true });
		expect(image?.className).toContain("opacity-100");
	});

	it("does not fetch a disabled preview and removes it after playback begins", async () => {
		videoState({ readyState: HTMLMediaElement.HAVE_CURRENT_DATA });
		await render({ preload: false });
		expect(container.querySelector("img")).toBeNull();
		await render({ visible: true });
		expect(container.querySelector("img")).not.toBeNull();
		await render({ preload: false });
		expect(container.querySelector("img")).toBeNull();
	});

	it("keeps a missing GIF out of the player and retries for a different video", async () => {
		videoState({ readyState: HTMLMediaElement.HAVE_CURRENT_DATA });
		await render({ visible: true });
		await act(async () =>
			container.querySelector("img")?.dispatchEvent(new Event("error")),
		);
		await render({ visible: true });
		expect(container.querySelector("img")).toBeNull();
		await render({
			videoId: "another-video" as PreviewProps["videoId"],
			visible: true,
		});
		const image = container.querySelector("img");
		expect(image?.src).toContain("videoId=another-video");
		expect(image?.className).toContain("opacity-0");
		await act(async () => image?.dispatchEvent(new Event("load")));
		expect(image?.className).toContain("opacity-100");
	});
});
