// @vitest-environment jsdom

import { Video } from "@cap/web-domain";
import { act, createElement, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	type ImageLoadingStatus,
	VideoThumbnail,
} from "@/components/VideoThumbnail";

vi.mock("@cap/ui", () => ({ LogoSpinner: () => null }));
vi.mock("@/lib/EffectRuntime", () => ({
	useEffectQuery: () => ({
		data: "https://storage.test/screen-capture.jpg",
		isPending: false,
		isError: false,
	}),
}));

function Thumbnail() {
	const [imageStatus, setImageStatus] = useState<ImageLoadingStatus>("loading");
	return createElement(VideoThumbnail, {
		videoId: Video.VideoId.make("video-1"),
		alt: "Recording Thumbnail",
		imageStatus,
		setImageStatus,
		showPreview: false,
	});
}

describe("VideoThumbnail with a signed thumbnail that was never written", () => {
	let root: Root;
	let container: HTMLDivElement;

	beforeEach(async () => {
		vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
		container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		await act(async () => root.render(createElement(Thumbnail)));
	});

	afterEach(async () => {
		await act(async () => root.unmount());
		container.remove();
		vi.unstubAllGlobals();
	});

	const image = () => {
		const element = container.querySelector("img");
		if (!element) throw new Error("thumbnail image not rendered");
		return element;
	};
	const placeholder = () =>
		Array.from(container.querySelectorAll("div")).find((div) =>
			div.style.backgroundImage.startsWith("linear-gradient"),
		);

	it("shows the placeholder and hides the broken image when it fails to load", async () => {
		await act(async () => {
			image().dispatchEvent(new Event("error"));
		});

		expect(placeholder()).toBeDefined();
		expect(image().className).toContain("opacity-0");
	});

	it("shows the image once it loads", async () => {
		await act(async () => {
			image().dispatchEvent(new Event("load"));
		});

		expect(placeholder()).toBeUndefined();
		expect(image().className).not.toContain("opacity-0");
	});
});
