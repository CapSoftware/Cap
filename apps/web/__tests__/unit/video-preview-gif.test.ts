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

const videoId = "w941rez2vj5aq98" as PreviewProps["videoId"];

describe("share video preview startup", () => {
	let container: HTMLDivElement;
	let root: Root;

	beforeEach(() => {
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
					visible: false,
					preload: true,
					...props,
				}),
			);
		});

	it("keeps the GIF out of server HTML until it can be shown", () => {
		const hiddenHtml = renderToStaticMarkup(
			createElement(VideoPreviewGif, {
				videoId,
				visible: false,
				preload: true,
			}),
		);
		expect(hiddenHtml).not.toContain("/api/video/preview");

		const visibleHtml = renderToStaticMarkup(
			createElement(VideoPreviewGif, {
				videoId,
				visible: true,
				preload: true,
			}),
		);
		expect(visibleHtml).toContain("/api/video/preview?videoId=w941rez2vj5aq98");
		expect(visibleHtml).toContain('loading="lazy"');
		expect(visibleHtml).toContain('fetchPriority="low"');
		expect(visibleHtml).toContain("opacity-0");
	});

	it("does not fetch while hidden, then reveals the low-priority image when ready", async () => {
		await render();
		expect(container.querySelector("img")).toBeNull();

		await render({ visible: true });
		const image = container.querySelector("img");
		expect(image).not.toBeNull();
		expect(image?.getAttribute("loading")).toBe("lazy");
		expect(image?.getAttribute("fetchPriority")).toBe("low");
		expect(image?.className).toContain("opacity-0");

		await act(async () => image?.dispatchEvent(new Event("load")));
		expect(container.querySelector("img")).toBe(image);
		expect(image?.className).toContain("opacity-100");
	});

	it("keeps a shown preloaded image mounted but removes a non-preloaded one", async () => {
		await render({ visible: true });
		const image = container.querySelector("img");
		expect(image).not.toBeNull();

		await render({ visible: false, preload: true });
		expect(container.querySelector("img")).toBe(image);
		expect(image?.className).toContain("opacity-0");

		await render({ visible: false, preload: false });
		expect(container.querySelector("img")).toBeNull();
	});

	it("keeps a missing GIF out of the player and retries for a different video", async () => {
		await render({ visible: true });
		await act(async () =>
			container.querySelector("img")?.dispatchEvent(new Event("error")),
		);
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
