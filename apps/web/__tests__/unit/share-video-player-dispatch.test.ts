import { type ComponentProps, createElement } from "react";
import { renderToReadableStream } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ShareVideo } from "@/app/s/[videoId]/_components/ShareVideo";

const playerCalls = vi.hoisted(() => ({
	cap: [] as Array<string | undefined>,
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
	useCaptionContext: () => ({
		selectedLanguage: "off",
		availableTranslations: [],
		isTranslating: false,
	}),
}));

vi.mock("@/app/s/[videoId]/_components/CapVideoPlayer", () => ({
	CapVideoPlayer: ({ videoSrc }: { videoSrc?: string }) => {
		playerCalls.cap.push(videoSrc);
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

describe("share video player dispatch", () => {
	beforeEach(() => {
		playerCalls.cap.length = 0;
		playerCalls.hls.length = 0;
	});

	it("keeps MP4 sources without an HLS ladder on the progressive player", async () => {
		const html = await render(props());

		expect(html).toContain('data-player="mp4"');
		expect(playerCalls.cap).toHaveLength(1);
		expect(playerCalls.cap[0]).toContain("videoType=mp4");
		expect(playerCalls.hls).toHaveLength(0);
	});

	it.each(["desktopMP4", "webMP4"] as const)(
		"routes %s sources with an HLS master key to the ladder player",
		async (type) => {
			const html = await render(
				props({
					source: {
						type,
						hlsMasterKey: "owner/video/hls/master.m3u8",
					} as ShareVideoProps["data"]["source"],
				}),
			);

			expect(html).toContain('data-player="hls"');
			expect(playerCalls.cap).toHaveLength(0);
			expect(playerCalls.hls).toHaveLength(1);
			expect(playerCalls.hls[0]).toContain("videoType=ladder-master");
		},
	);

	it("uses a ladder master for other source types that carry one", async () => {
		await render(
			props({
				source: {
					type: "MediaConvert",
					hlsMasterKey: "owner/video/hls/master.m3u8",
				} as ShareVideoProps["data"]["source"],
			}),
		);

		expect(playerCalls.cap).toHaveLength(0);
		expect(playerCalls.hls).toHaveLength(1);
		expect(playerCalls.hls[0]).toContain("videoType=ladder-master");
	});

	it("ignores an empty HLS master key", async () => {
		const html = await render(
			props({
				source: {
					type: "desktopMP4",
					hlsMasterKey: "",
				} as ShareVideoProps["data"]["source"],
			}),
		);

		expect(html).toContain('data-player="mp4"');
		expect(playerCalls.cap).toHaveLength(1);
		expect(playerCalls.cap[0]).toContain("videoType=mp4");
		expect(playerCalls.hls).toHaveLength(0);
	});
});
