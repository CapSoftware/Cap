// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ComponentProps, createElement, createRef } from "react";
import { createRoot } from "react-dom/client";
import {
	afterAll,
	afterEach,
	beforeAll,
	describe,
	expect,
	it,
	vi,
} from "vitest";
import { CapVideoPlayer } from "@/app/s/[videoId]/_components/CapVideoPlayer";

vi.mock("@cap/ui", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/ui")>()),
	LogoSpinner: () => null,
}));

vi.mock("next/dynamic", () => ({ default: () => () => null }));
vi.mock("@/actions/video/retry-processing", () => ({
	retryVideoProcessing: vi.fn(),
}));
vi.mock("@/app/s/[videoId]/_components/CommentStamp", () => ({
	default: () => null,
}));
vi.mock("@/app/s/[videoId]/_components/VideoPreviewGif", () => ({
	VideoPreviewGif: () => null,
}));
vi.mock("@/app/s/[videoId]/_components/caption-tracks", () => ({
	bindCaptionTrackCueText: () => () => undefined,
}));
vi.mock("@/app/s/[videoId]/_components/mp4-level-patch", () => ({
	AVC_LEVEL_IOS_HARDWARE_CEILING: 42,
	createLevelPatchedMp4ObjectUrl: vi.fn(),
	isIosSafari: () => false,
	probeAvcLevelFromUrl: vi.fn(),
}));
vi.mock("@/app/s/[videoId]/_components/video-frame-thumbnail", () => ({
	captureVideoFrameDataUrl: () => undefined,
}));

const actEnvironment = globalThis as typeof globalThis & {
	IS_REACT_ACT_ENVIRONMENT?: boolean;
};

const BEFORE_SAVE =
	"https://v.cap.so/owner/video/editor/before.mp4?Signature=fixture";
const AFTER_SAVE =
	"https://v.cap.so/owner/video/editor/after.mp4?Signature=fixture";

function response(url: string, status: number): Response {
	const result = new Response(null, { status });
	Object.defineProperties(result, {
		url: { value: url },
		redirected: { value: false },
	});
	return result;
}

function props(
	overrides: Partial<ComponentProps<typeof CapVideoPlayer>>,
): ComponentProps<typeof CapVideoPlayer> {
	return {
		videoSrc: "/api/playlist?videoType=mp4",
		enableCrossOrigin: true,
		videoId: "fixture-video" as ComponentProps<
			typeof CapVideoPlayer
		>["videoId"],
		chaptersSrc: "",
		captionsSrc: "",
		videoRef: createRef<HTMLVideoElement>(),
		hasActiveUpload: false,
		disablePreviewGif: true,
		...overrides,
	};
}

// One QueryClient for the whole tab, the way the app provider keeps it across
// client-side navigations between the share page and the editor.
async function visit(
	client: QueryClient,
	playerProps: ComponentProps<typeof CapVideoPlayer>,
) {
	const container = document.createElement("div");
	document.body.append(container);
	const root = createRoot(container);
	await act(async () => {
		root.render(
			createElement(
				QueryClientProvider,
				{ client },
				createElement(CapVideoPlayer, playerProps),
			),
		);
	});
	const src = async () => {
		let value: string | null = null;
		await vi.waitFor(() => {
			value = container.querySelector("video")?.getAttribute("src") ?? null;
			expect(value).not.toBeNull();
		});
		return value;
	};
	const leave = async () => {
		await act(async () => root.unmount());
		container.remove();
	};
	return { src, leave };
}

function patchMediaTrackLists() {
	Object.defineProperty(HTMLMediaElement.prototype, "audioTracks", {
		configurable: true,
		get: () => undefined,
	});
	const textTracks = Object.assign(new EventTarget(), {
		length: 0,
		onaddtrack: null,
		onremovetrack: null,
		onchange: null,
		getTrackById: () => null,
		[Symbol.iterator]: () => ([] as TextTrack[])[Symbol.iterator](),
	}) as unknown as TextTrackList;
	Object.defineProperty(HTMLMediaElement.prototype, "textTracks", {
		configurable: true,
		get: () => textTracks,
	});
}

class NoopResizeObserver {
	observe() {}
	unobserve() {}
	disconnect() {}
}

describe("share player after a Save in the same tab", () => {
	beforeAll(() => {
		actEnvironment.IS_REACT_ACT_ENVIRONMENT = true;
		patchMediaTrackLists();
	});

	afterEach(() => {
		vi.unstubAllGlobals();
		document.body.replaceChildren();
	});

	afterAll(() => {
		delete actEnvironment.IS_REACT_ACT_ENVIRONMENT;
	});

	it("plays the saved file signed on the server, not the one resolved before", async () => {
		vi.stubGlobal("fetch", vi.fn<typeof fetch>());
		vi.stubGlobal("ResizeObserver", NoopResizeObserver);
		const client = new QueryClient({
			defaultOptions: { queries: { retry: false } },
		});
		try {
			const before = await visit(
				client,
				props({
					initialPlaybackUrl: Promise.resolve(BEFORE_SAVE),
					serverPlaybackUrl: BEFORE_SAVE,
					sourceRevision: "before",
				}),
			);
			expect(await before.src()).toBe(BEFORE_SAVE);
			await before.leave();

			const after = await visit(
				client,
				props({
					initialPlaybackUrl: Promise.resolve(AFTER_SAVE),
					serverPlaybackUrl: AFTER_SAVE,
					sourceRevision: "after",
				}),
			);
			expect(await after.src()).toBe(AFTER_SAVE);
			await after.leave();
		} finally {
			client.clear();
		}
	});

	it("plays the saved file signed on the client, not the one resolved before", async () => {
		const fetchImpl = vi.fn<typeof fetch>(async (input) =>
			response(String(input), 206),
		);
		vi.stubGlobal("fetch", fetchImpl);
		vi.stubGlobal("ResizeObserver", NoopResizeObserver);
		const client = new QueryClient({
			defaultOptions: { queries: { retry: false } },
		});
		try {
			const before = await visit(
				client,
				props({
					initialPlaybackUrl: Promise.resolve(BEFORE_SAVE),
					sourceRevision: "before",
				}),
			);
			expect(await before.src()).toBe(BEFORE_SAVE);
			await before.leave();

			const after = await visit(
				client,
				props({
					initialPlaybackUrl: Promise.resolve(AFTER_SAVE),
					sourceRevision: "after",
				}),
			);
			expect(await after.src()).toBe(AFTER_SAVE);
			await after.leave();
		} finally {
			client.clear();
		}
	});

	it("reuses the resolved source when the file has not changed", async () => {
		const fetchImpl = vi.fn<typeof fetch>(async (input) =>
			response(String(input), 206),
		);
		vi.stubGlobal("fetch", fetchImpl);
		vi.stubGlobal("ResizeObserver", NoopResizeObserver);
		const client = new QueryClient({
			defaultOptions: { queries: { retry: false } },
		});
		try {
			const first = await visit(
				client,
				props({
					initialPlaybackUrl: Promise.resolve(BEFORE_SAVE),
					sourceRevision: "same",
				}),
			);
			expect(await first.src()).toBe(BEFORE_SAVE);
			await first.leave();
			const probes = fetchImpl.mock.calls.length;

			const again = await visit(
				client,
				props({
					initialPlaybackUrl: Promise.resolve(AFTER_SAVE),
					sourceRevision: "same",
				}),
			);
			expect(await again.src()).toBe(BEFORE_SAVE);
			expect(fetchImpl).toHaveBeenCalledTimes(probes);
			await again.leave();
		} finally {
			client.clear();
		}
	});
});
