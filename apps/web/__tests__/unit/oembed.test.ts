import { Video } from "@cap/web-domain";
import { JSDOM } from "jsdom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { buildOEmbedVideo, parseCapShareUrl } from "@/lib/oembed";
import type { PublicShareVideo } from "@/lib/public-share-video";

const { webEnv } = vi.hoisted(() => ({
	webEnv: { WEB_URL: "https://cap.so" },
}));

vi.mock("@cap/env", () => ({
	serverEnv: () => webEnv,
}));

const video: PublicShareVideo = {
	id: Video.VideoId.make("abc123"),
	name: "Cap walkthrough",
	ownerId: "owner123",
	ownerName: "Richie",
	isScreenshot: false,
	sourceType: "desktopMP4",
	width: 1920,
	height: 1080,
	duration: 64.4,
};

describe("Cap oEmbed", () => {
	beforeEach(() => {
		webEnv.WEB_URL = "https://cap.so";
	});

	it.each([
		["https://cap.so/s/abc123", "abc123"],
		["https://www.cap.so/s/abc123?t=3", "abc123"],
		["https://cap.link/abc123", "abc123"],
		["https://www.cap.link/abc123?foo=bar", "abc123"],
	])("parses supported share URL %s", (url, expected) => {
		expect(parseCapShareUrl(url)).toBe(expected);
	});

	it.each([
		"http://cap.so/s/abc123",
		"https://example.com/s/abc123",
		"https://cap.so/embed/abc123",
		"https://cap.link/video/demo.mp4",
		"https://cap.so/s/abc123/extra",
		"not-a-url",
	])("rejects unsupported URL %s", (url) => {
		expect(parseCapShareUrl(url)).toBeNull();
	});

	it("parses /s/<id> on the configured web host", () => {
		webEnv.WEB_URL = "https://www.Video.example.com";
		expect(parseCapShareUrl("https://video.example.com/s/abc123")).toBe(
			"abc123",
		);
		expect(parseCapShareUrl("https://www.video.example.com/s/abc123?t=3")).toBe(
			"abc123",
		);
	});

	it("keeps cap.so and cap.link links when the server is self-hosted", () => {
		webEnv.WEB_URL = "https://video.example.com";
		expect(parseCapShareUrl("https://cap.so/s/abc123")).toBe("abc123");
		expect(parseCapShareUrl("https://www.cap.so/s/abc123")).toBe("abc123");
		expect(parseCapShareUrl("https://cap.link/abc123")).toBe("abc123");
	});

	it("rejects an unrelated host, http, and the short cap.link shape on the configured host", () => {
		webEnv.WEB_URL = "https://video.example.com";
		expect(parseCapShareUrl("https://example.com/s/abc123")).toBeNull();
		expect(parseCapShareUrl("http://video.example.com/s/abc123")).toBeNull();
		expect(parseCapShareUrl("http://cap.so/s/abc123")).toBeNull();
		expect(parseCapShareUrl("https://video.example.com/abc123")).toBeNull();
	});

	it("returns a responsive video response with preserved dimensions", () => {
		const result = buildOEmbedVideo({
			video,
			webUrl: "https://cap.so",
			maxWidth: "640",
			maxHeight: "400",
		});

		expect(result).toMatchObject({
			version: "1.0",
			type: "video",
			provider_name: "Cap",
			title: "Cap walkthrough",
			author_name: "Richie",
			cache_age: 300,
			width: 640,
			height: 360,
			duration: 64,
		});
		expect(result.html).toContain('src="https://cap.so/embed/abc123"');
		expect(result.html).toContain(
			'style="border:0;width:100%;max-width:640px;height:auto;aspect-ratio:640/360"',
		);
		expect(result.thumbnail_url).toBeUndefined();
	});

	it("never exceeds either requested dimension", () => {
		const result = buildOEmbedVideo({
			video,
			webUrl: "https://cap.so",
			maxWidth: "1000",
			maxHeight: "300",
		});

		expect(result.width).toBe(533);
		expect(result.html).toContain("max-width:533px;");
		expect(result.height).toBe(300);
		expect(result.thumbnail_url).toBeUndefined();
	});

	it("fills the available width when discovery has no size limits", () => {
		const result = buildOEmbedVideo({
			video: { ...video, width: 360, height: 640 },
			webUrl: "https://cap.so",
		});
		expect(result.html).toContain(
			"width:100%;height:auto;aspect-ratio:360/640",
		);
	});

	it("includes the full thumbnail when no smaller dimensions are requested", () => {
		const result = buildOEmbedVideo({
			video,
			webUrl: "https://cap.so",
		});

		expect(result.thumbnail_url).toBe(
			"https://cap.so/api/video/og?videoId=abc123",
		);
		expect(result.thumbnail_width).toBe(1200);
		expect(result.thumbnail_height).toBe(630);
	});
});

describe("oEmbed iframe sizing", () => {
	it.each([
		{ width: 1920, height: 1080, maxWidth: "640", expectedHeight: 360 },
		{ width: 1080, height: 1920, maxWidth: "360", expectedHeight: 640 },
		{ width: 1080, height: 1080, maxWidth: "480", expectedHeight: 480 },
	])(
		"lets the iframe height follow its width for $width x $height videos",
		({ width, height, maxWidth, expectedHeight }) => {
			const result = buildOEmbedVideo({
				video: { ...video, width, height },
				webUrl: "https://cap.so",
				maxWidth,
			});
			const dom = new JSDOM(result.html);
			try {
				const iframe = dom.window.document.querySelector("iframe");
				expect(iframe?.width).toBe(maxWidth);
				expect(iframe?.height).toBe(String(expectedHeight));
				expect(iframe?.style.width).toBe("100%");
				expect(iframe?.style.maxWidth).toBe(`${maxWidth}px`);
				expect(iframe?.style.height).toBe("auto");
				expect(iframe?.style.aspectRatio).toBe(
					`${result.width}/${result.height}`,
				);
			} finally {
				dom.window.close();
			}
		},
	);
});
