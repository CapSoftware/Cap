import { type ComponentProps, createElement } from "react";
import { renderToReadableStream } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ShareVideo } from "@/app/s/[videoId]/_components/ShareVideo";

const playerCalls = vi.hoisted(() => ({
	cap: [] as Array<string | undefined>,
	hls: [] as Array<string | undefined>,
	captionHandlers: [] as Array<{
		onCaptionsShown?: () => void;
		onCaptionLanguageChange?: (language: string) => void;
	}>,
}));
const transcriptCalls = vi.hoisted(
	() =>
		[] as Array<{
			status: string | null | undefined;
			enabled: boolean | undefined;
		}>,
);
const captionState = vi.hoisted(() => ({
	captionFetchesReady: false,
	markCaptionFetchesReady: vi.fn(),
}));

vi.mock("@cap/env", () => ({
	NODE_ENV: "production",
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://cap.so" },
}));

vi.mock("@cap/ui", async () => {
	const { createElement } = await import("react");
	return {
		Logo: () => createElement("span", null, "Cap"),
		Button: ({ href, children }: ComponentProps<"a">) =>
			href
				? createElement("a", { href }, children)
				: createElement("button", { type: "button" }, children),
	};
});

vi.mock("next/navigation", () => ({
	useRouter: () => ({ refresh: vi.fn() }),
}));

vi.mock("next/dynamic", () =>
	vi.importActual<typeof import("next/dynamic")>(
		"next/dist/esm/shared/lib/app-dynamic",
	),
);

vi.mock("hooks/use-transcript", () => ({
	useTranscript: (
		_videoId: string,
		transcriptionStatus?: string | null,
		options?: { enabled?: boolean },
	) => {
		transcriptCalls.push({
			status: transcriptionStatus,
			enabled: options?.enabled,
		});
		return { data: null, error: null };
	},
}));

vi.mock("hooks/use-live-transcript", () => ({
	useLiveTranscript: () => ({ data: null }),
}));

vi.mock("@/actions/video/finalize-desktop-segments", () => ({
	finalizeDesktopSegmentsRecording: vi.fn(),
}));

vi.mock("@/app/s/[videoId]/_components/CaptionContext", () => ({
	useCaptionContext: () => ({
		selectedLanguage: "off",
		availableTranslations: [],
		isTranslating: false,
		captionFetchesReady: captionState.captionFetchesReady,
		markCaptionFetchesReady: captionState.markCaptionFetchesReady,
		setSelectedLanguage: vi.fn(),
	}),
}));

vi.mock("@/app/s/[videoId]/_components/CapVideoPlayer", () => ({
	CapVideoPlayer: ({
		videoSrc,
		onCaptionsShown,
		onCaptionLanguageChange,
	}: {
		videoSrc?: string;
		onCaptionsShown?: () => void;
		onCaptionLanguageChange?: (language: string) => void;
	}) => {
		playerCalls.cap.push(videoSrc);
		playerCalls.captionHandlers.push({
			onCaptionsShown,
			onCaptionLanguageChange,
		});
		return createElement("video", { "data-player": "mp4" });
	},
}));

vi.mock("@/app/s/[videoId]/_components/HLSVideoPlayer", () => ({
	HLSVideoPlayer: ({ videoSrc }: { videoSrc?: string }) => {
		playerCalls.hls.push(videoSrc);
		return createElement("video", { "data-player": "hls" });
	},
}));

vi.mock("@/app/s/[videoId]/_components/RecordingInProgress", () => ({
	PreparingVideoOverlay: () => createElement("div", null, "Preparing video"),
	RecordingInProgressOverlay: () => null,
}));

type ShareVideoProps = ComponentProps<typeof ShareVideo>;

function props(
	overrides: Partial<ShareVideoProps["data"]> = {},
): ShareVideoProps {
	return {
		data: {
			id: "video-id",
			owner: { id: "owner-id", isPro: true },
			duration: 60,
			metadata: null,
			transcriptionStatus: null,
			source: { type: "desktopMP4" },
			...overrides,
		} as ShareVideoProps["data"],
		comments: [],
		isEditProcessing: false,
	};
}

async function render(props: ShareVideoProps) {
	const stream = await renderToReadableStream(createElement(ShareVideo, props));
	await stream.allReady;
	return new Response(stream).text();
}

beforeEach(() => {
	playerCalls.cap.length = 0;
	playerCalls.hls.length = 0;
	playerCalls.captionHandlers.length = 0;
	transcriptCalls.length = 0;
	captionState.captionFetchesReady = false;
	captionState.markCaptionFetchesReady.mockClear();
});

describe("share video player dispatch", () => {
	it("keeps MP4 sources on the progressive player", async () => {
		const html = await render(props());

		expect(html).toContain('data-player="mp4"');
		expect(playerCalls.cap).toHaveLength(1);
		expect(playerCalls.cap[0]).toContain("videoType=mp4");
		expect(playerCalls.hls).toHaveLength(0);
	});

	it("does not route MP4 sources with an HLS master key to a ladder playlist", async () => {
		const html = await render(
			props({
				source: {
					type: "desktopMP4",
					hlsMasterKey: "owner/video/hls/master.m3u8",
				} as ShareVideoProps["data"]["source"],
			}),
		);

		expect(html).toContain('data-player="mp4"');
		expect(playerCalls.cap).toHaveLength(1);
		expect(playerCalls.cap[0]).toContain("videoType=mp4");
		expect(playerCalls.hls).toHaveLength(0);
	});
});

describe("share video caption startup", () => {
	it("fetches the transcript immediately when captions start visible", async () => {
		await render(props({ transcriptionStatus: "COMPLETE" }));

		expect(transcriptCalls).toEqual([{ status: "COMPLETE", enabled: true }]);
	});

	it("defers the player transcript when captions start off", async () => {
		await render({
			...props({ transcriptionStatus: "COMPLETE" }),
			captionsInitiallyOff: true,
		});

		expect(transcriptCalls).toEqual([{ status: "COMPLETE", enabled: false }]);
	});

	it("fetches the player transcript once deferred caption fetches are ready", async () => {
		captionState.captionFetchesReady = true;
		await render({
			...props({ transcriptionStatus: "COMPLETE" }),
			captionsInitiallyOff: true,
		});

		expect(transcriptCalls).toEqual([{ status: "COMPLETE", enabled: true }]);
	});

	it("does not fetch a player transcript when captions are disabled", async () => {
		captionState.captionFetchesReady = true;
		await render({
			...props({ transcriptionStatus: "COMPLETE" }),
			areCaptionsDisabled: true,
		});

		expect(transcriptCalls).toEqual([{ status: "COMPLETE", enabled: false }]);
	});

	it("opens caption fetches as soon as the viewer turns captions on", async () => {
		await render({
			...props({ transcriptionStatus: "COMPLETE" }),
			captionsInitiallyOff: true,
		});
		const handlers = playerCalls.captionHandlers[0];
		expect(captionState.markCaptionFetchesReady).not.toHaveBeenCalled();

		handlers?.onCaptionsShown?.();
		expect(captionState.markCaptionFetchesReady).toHaveBeenCalledTimes(1);

		handlers?.onCaptionLanguageChange?.("off");
		expect(captionState.markCaptionFetchesReady).toHaveBeenCalledTimes(1);

		handlers?.onCaptionLanguageChange?.("es");
		expect(captionState.markCaptionFetchesReady).toHaveBeenCalledTimes(2);
	});
});
