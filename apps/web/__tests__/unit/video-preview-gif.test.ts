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

let playable: () => void;
const mocks = vi.hoisted(() => ({ whenPlayable: vi.fn() }));
vi.mock("@/app/s/[videoId]/_components/when-playable", () => mocks);

type PreviewProps = ComponentProps<typeof VideoPreviewGif>;

const videoId = "w941rez2vj5aq98" as PreviewProps["videoId"];

describe("share video preview startup", () => {
	let container: HTMLDivElement;
	let root: Root;

	beforeEach(() => {
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		const frame = new Promise<void>((resolve) => {
			playable = resolve;
		});
		mocks.whenPlayable.mockReturnValue(frame);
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
					...props,
				}),
			);
		});

	it("does not fetch the GIF until the video has a frame", async () => {
		const html = renderToStaticMarkup(
			createElement(VideoPreviewGif, { videoId, visible: false }),
		);
		expect(html).toBe("");
		await render({ visible: true });
		expect(container.querySelector("img")).toBeNull();
		await act(async () => playable());
		const image = container.querySelector("img");
		expect(image?.src).toContain("/api/video/preview?videoId=w941rez2vj5aq98");
		expect(image?.getAttribute("fetchpriority")).toBe("low");
		expect(image?.className).toContain("opacity-0");
		await act(async () => image?.dispatchEvent(new Event("load")));
		expect(image?.className).toContain("opacity-100");
	});

	it("removes the GIF after playback begins", async () => {
		playable();
		await render({ visible: true });
		expect(container.querySelector("img")).not.toBeNull();
		await render({ visible: false });
		expect(container.querySelector("img")).toBeNull();
	});

	it("keeps a missing GIF out of the player and retries for a different video", async () => {
		playable();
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
