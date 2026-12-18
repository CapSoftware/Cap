// @vitest-environment jsdom

import { act, type ComponentProps, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { VideoThumbnail } from "@/components/VideoThumbnail";

vi.mock("next/image", () => ({
	default: ({
		fill: _fill,
		unoptimized: _unoptimized,
		...props
	}: ComponentProps<"img"> & { fill?: boolean; unoptimized?: boolean }) =>
		createElement("img", props),
}));
vi.mock("@/lib/EffectRuntime", () => ({
	useEffectQuery: () => ({ data: "/poster.jpg", isSuccess: true }),
}));
vi.mock("@/lib/Requests/ThumbnailRequest", () => ({
	ThumbnailRequest: { queryKey: (id: string) => ["thumbnail", id] },
}));

type Props = ComponentProps<typeof VideoThumbnail>;
let card: HTMLDivElement;
let root: Root;

const render = (props: Partial<Props> = {}) =>
	act(() => {
		root.render(
			<VideoThumbnail
				videoId={"video-a" as Props["videoId"]}
				imageStatus="success"
				setImageStatus={vi.fn()}
				alt="Poster"
				videoDuration={63}
				{...props}
			/>,
		);
	});
const hover = (inside: boolean) =>
	act(() => {
		card.dispatchEvent(new MouseEvent(inside ? "mouseenter" : "mouseleave"));
	});
const advance = (ms: number) =>
	act(() => {
		vi.advanceTimersByTime(ms);
	});
const preview = () =>
	card.querySelector<HTMLImageElement>('img[aria-hidden="true"]');
const load = () =>
	act(() => {
		preview()?.dispatchEvent(new Event("load"));
	});

beforeEach(() => {
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
	vi.stubGlobal("matchMedia", () => ({ matches: false }));
	card = document.createElement("div");
	card.setAttribute("data-thumbnail-hover", "");
	document.body.append(card);
	root = createRoot(card);
	render();
});

afterEach(() => {
	act(() => root.unmount());
	card.remove();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

it("skips quick passes and honours reduced motion or a touch-only pointer", () => {
	hover(true);
	advance(90);
	hover(false);
	advance(250);
	expect(preview()).toBeNull();
	vi.stubGlobal("matchMedia", () => ({ matches: true }));
	hover(true);
	advance(250);
	expect(preview()).toBeNull();
	hover(false);
	expect(vi.getTimerCount()).toBe(0);
});

it("fades each loaded image out over the poster and starts cached re-entry hidden", () => {
	const poster = card.querySelector("img");
	for (let i = 0; i < 2; i++) {
		hover(true);
		advance(150);
		const image = preview();
		expect(image).not.toBeNull();
		expect(image?.hasAttribute("data-visible")).toBe(false);
		load();
		expect(image?.hasAttribute("data-visible")).toBe(true);
		hover(false);
		advance(75);
		expect(preview()).toBe(image);
		expect(image?.hasAttribute("data-visible")).toBe(false);
		advance(125);
		expect(preview()).toBeNull();
		expect(card.querySelector("img")).toBe(poster);
	}
});

it("reverses a fade without loading a second image", () => {
	hover(true);
	advance(150);
	load();
	const image = preview();
	hover(false);
	advance(80);
	hover(true);
	advance(260);
	expect(preview()).toBe(image);
	expect(image?.hasAttribute("data-visible")).toBe(true);
	expect(vi.getTimerCount()).toBe(0);
});

it("drops pending images immediately and cancels delayed work when disabled", () => {
	hover(true);
	advance(150);
	const pending = preview();
	hover(false);
	expect(preview()).toBeNull();
	act(() => {
		pending?.dispatchEvent(new Event("load"));
	});
	expect(preview()).toBeNull();
	render({ showPreview: false });
	expect(vi.getTimerCount()).toBe(0);
	hover(true);
	advance(300);
	expect(preview()).toBeNull();
});

it("keeps failed previews hidden until the card switches to another recording", () => {
	hover(true);
	advance(150);
	act(() => {
		preview()?.dispatchEvent(new Event("error"));
	});
	hover(false);
	advance(200);
	hover(true);
	advance(200);
	expect(preview()).toBeNull();
	render({ videoId: "video-b" as Props["videoId"] });
	hover(true);
	advance(150);
	expect(preview()?.src).toContain("videoId=video-b");
	load();
	hover(false);
	render({ hasActiveUpload: true });
	expect(vi.getTimerCount()).toBe(0);
	expect(preview()).toBeNull();
});
