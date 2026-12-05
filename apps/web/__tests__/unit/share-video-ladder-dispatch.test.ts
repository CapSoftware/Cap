import { type ComponentProps, createElement } from "react";
import { renderToReadableStream } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ShareVideo } from "@/app/s/[videoId]/_components/ShareVideo";

const playerSources = vi.hoisted(() => ({
	mp4: [] as Array<string | undefined>,
	hls: [] as Array<string | undefined>,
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
	useTranscript: () => ({ data: null, error: null }),
}));

vi.mock("hooks/use-live-transcript", () => ({
	useLiveTranscript: () => ({ data: null }),
}));

vi.mock("@/actions/video/finalize-desktop-segments", () => ({
	finalizeDesktopSegmentsRecording: vi.fn(),
}));

vi.mock("@/app/s/[videoId]/_components/CaptionContext", () => ({
	useCaptionContext: () => ({ selectedLanguage: "off" }),
}));

vi.mock("@/app/s/[videoId]/_components/CapVideoPlayer", () => ({
	CapVideoPlayer: ({ videoSrc }: { videoSrc?: string }) => {
		playerSources.mp4.push(videoSrc);
		return createElement("video", { "data-player": "mp4" });
	},
}));

vi.mock("@/app/s/[videoId]/_components/HLSVideoPlayer", () => ({
	HLSVideoPlayer: ({ videoSrc }: { videoSrc?: string }) => {
		playerSources.hls.push(videoSrc);
		return createElement("video", { "data-player": "hls" });
	},
}));

vi.mock("@/app/s/[videoId]/_components/RecordingInProgress", () => ({
	PreparingVideoOverlay: () => createElement("div", null, "Preparing video"),
	RecordingInProgressOverlay: () => null,
}));

type ShareVideoProps = ComponentProps<typeof ShareVideo>;
type Source = ShareVideoProps["data"]["source"];

const render = async (source: unknown) => {
	const stream = await renderToReadableStream(
		createElement(ShareVideo, {
			data: {
				id: "video-id",
				owner: { id: "owner-id", isPro: true },
				duration: 60,
				metadata: null,
				transcriptionStatus: null,
				source: source as Source,
			} as ShareVideoProps["data"],
			comments: [],
			isEditProcessing: false,
		}),
	);
	await stream.allReady;
	return new Response(stream).text();
};

const ladderKey = "owner-id/video-id/hls/master.m3u8";

beforeEach(() => {
	playerSources.mp4.length = 0;
	playerSources.hls.length = 0;
});

describe("share video ladder dispatch", () => {
	it.each(["desktopMP4", "webMP4", "MediaConvert"])(
		"plays a %s source with an HLS ladder through the ladder master",
		async (type) => {
			const html = await render({ type, hlsMasterKey: ladderKey });
			expect(html).toContain('data-player="hls"');
			expect(playerSources.mp4).toHaveLength(0);
			expect(playerSources.hls).toEqual([
				"/api/playlist?userId=owner-id&videoId=video-id&videoType=ladder-master",
			]);
		},
	);

	it.each([
		["no ladder", { type: "desktopMP4" }],
		["an empty ladder key", { type: "desktopMP4", hlsMasterKey: "" }],
		["a non-string ladder key", { type: "webMP4", hlsMasterKey: 1 }],
	])("keeps an MP4 source with %s on the MP4 player", async (_, source) => {
		const html = await render(source);
		expect(html).toContain('data-player="mp4"');
		expect(playerSources.hls).toHaveLength(0);
		expect(playerSources.mp4).toEqual([
			"/api/playlist?userId=owner-id&videoId=video-id&videoType=mp4",
		]);
	});

	it("keeps segmented recordings on the segments master", async () => {
		await render({ type: "desktopSegments", hlsMasterKey: ladderKey });
		expect(playerSources.hls).toHaveLength(1);
		expect(playerSources.hls[0]).toContain("videoType=segments-master");
	});

	it("keeps MediaConvert sources without a ladder on their playlist", async () => {
		await render({ type: "MediaConvert" });
		expect(playerSources.hls).toHaveLength(1);
		expect(playerSources.hls[0]).not.toContain("ladder-master");
	});
});
