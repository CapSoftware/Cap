import { describe, expect, it } from "vitest";
import {
	buildShareScreenshotMetadata,
	buildShareVideoMetadata,
	getShareVideoUrls,
} from "@/lib/share-video-metadata";

describe("share video metadata", () => {
	it("generates valid canonical player, stream, and oEmbed URLs", () => {
		const urls = getShareVideoUrls({
			videoId: "video123",
			sourceType: "desktopMP4",
			webUrl: "https://cap.so",
		});

		expect(urls.shareUrl).toBe("https://cap.so/s/video123");
		expect(urls.playerUrl).toBe("https://cap.so/embed/video123");
		expect(urls.streamUrl).toBe(
			"https://cap.so/api/playlist?videoId=video123&videoType=mp4",
		);
		expect(urls.oEmbedUrl).toContain(
			"/api/oembed?url=https%3A%2F%2Fcap.so%2Fs%2Fvideo123&format=json",
		);
	});

	it("advertises a custom domain but keeps the player and oEmbed canonical", () => {
		const urls = getShareVideoUrls({
			videoId: "video123",
			sourceType: "desktopMP4",
			webUrl: "https://looms.example.com",
			canonicalWebUrl: "https://cap.so",
		});

		expect(urls.shareUrl).toBe("https://looms.example.com/s/video123");
		expect(urls.previewImageUrl).toContain("https://looms.example.com/");
		expect(urls.ogImageUrl).toContain("https://looms.example.com/");
		expect(urls.streamUrl).toContain("https://looms.example.com/");
		// `/embed/` redirects off a custom domain and `/api/oembed` rejects a
		// custom domain `url`, so both stay on the default origin.
		expect(urls.playerUrl).toBe("https://cap.so/embed/video123");
		expect(urls.oEmbedUrl).toBe(
			"https://cap.so/api/oembed?url=https%3A%2F%2Fcap.so%2Fs%2Fvideo123&format=json",
		);
	});

	it("emits video metadata used by Open Graph and Twitter players", () => {
		const metadata = buildShareVideoMetadata({
			videoId: "video123",
			name: "Product demo",
			sourceType: "desktopMP4",
			webUrl: "https://cap.so",
			width: null,
			height: null,
			advertiseIframelyPlayer: true,
		});

		expect(metadata.openGraph).toMatchObject({
			type: "video.other",
			url: "https://cap.so/s/video123",
			siteName: "Cap",
		});
		const videos =
			metadata.openGraph && "videos" in metadata.openGraph
				? metadata.openGraph.videos
				: undefined;
		expect(Array.isArray(videos) ? videos[0] : videos).toMatchObject({
			url: "https://cap.so/api/playlist?videoId=video123&videoType=mp4",
			secureUrl: "https://cap.so/api/playlist?videoId=video123&videoType=mp4",
			type: "video/mp4",
		});
		expect(metadata.twitter).toMatchObject({
			card: "player",
			players: {
				playerUrl: "https://cap.so/embed/video123",
				streamUrl: "https://cap.so/api/playlist?videoId=video123&videoType=mp4",
			},
		});
		expect(metadata.alternates?.types?.["text/markdown"]).toBe(
			`${metadata.alternates?.canonical}.md`,
		);
		expect(metadata.alternates?.types?.["application/json+oembed"]).toEqual([
			{
				title: "Product demo | Cap Recording",
				url: expect.any(String),
			},
		]);
		expect(metadata.icons).toEqual({
			other: [
				{
					rel: "iframely player",
					url: "https://cap.so/embed/video123",
					type: "text/html",
					media: "(aspect-ratio: 1280/720)",
				},
			],
		});
		expect(metadata.other).toEqual({
			"twitter:player:stream:content_type": "video/mp4",
		});
	});

	it("describes a screenshot as a large image with no player or video", () => {
		const metadata = buildShareScreenshotMetadata({
			videoId: "shot123",
			name: "Pricing table",
			webUrl: "https://looms.example.com",
			thumbnailVersion: null,
		});

		expect(metadata.openGraph).toEqual({
			type: "website",
			url: "https://looms.example.com/s/shot123",
			siteName: "Cap",
			title: "Pricing table | Cap Screenshot",
			description: "View this screenshot on Cap",
			ttl: 300,
			images: [
				{
					url: "https://looms.example.com/api/video/og?videoId=shot123",
					width: 1200,
					height: 630,
					type: "image/png",
				},
			],
		});
		expect(metadata.twitter).toEqual({
			card: "summary_large_image",
			title: "Pricing table | Cap Screenshot",
			description: "View this screenshot on Cap",
			images: ["https://looms.example.com/api/video/og?videoId=shot123"],
		});
		expect(metadata.alternates).toEqual({
			canonical: "https://looms.example.com/s/shot123",
			types: { "text/markdown": "https://looms.example.com/s/shot123.md" },
		});
		expect(metadata.icons).toBeUndefined();
		expect(metadata.other).toBeUndefined();
	});

	it("does not advertise a direct Iframely player by default", () => {
		const metadata = buildShareVideoMetadata({
			videoId: "video123",
			name: "Product demo",
			sourceType: "desktopMP4",
			webUrl: "https://cap.so",
			width: null,
			height: null,
		});

		expect(metadata.icons).toBeUndefined();
	});

	it.each([
		[1080, 1920],
		[1920, 1080],
		[1440, 1080],
	])(
		"preserves %ix%i recording dimensions in link previews",
		(width, height) => {
			const metadata = buildShareVideoMetadata({
				videoId: "video123",
				name: "Product demo",
				sourceType: "desktopMP4",
				webUrl: "https://cap.so",
				width,
				height,
				advertiseIframelyPlayer: true,
			});

			expect(metadata.openGraph).toMatchObject({
				videos: [{ width, height }],
			});
			expect(metadata.twitter).toMatchObject({
				players: { width, height },
			});
			expect(metadata.icons).toMatchObject({
				other: [{ media: `(aspect-ratio: ${width}/${height})` }],
			});
		},
	);

	it.each([
		[null, null],
		[1080, null],
		[null, 1920],
		[0, 1920],
		[1080, 0],
	])("uses default dimensions when %s x %s is incomplete", (width, height) => {
		const metadata = buildShareVideoMetadata({
			videoId: "video123",
			name: "Product demo",
			sourceType: "desktopMP4",
			webUrl: "https://cap.so",
			width,
			height,
		});

		expect(metadata.openGraph).toMatchObject({
			videos: [{ width: 1280, height: 720 }],
		});
		expect(metadata.twitter).toMatchObject({
			players: { width: 1280, height: 720 },
		});
	});

	it.each([
		["MediaConvert", "master"],
		["local", "master"],
		["desktopSegments", "segments-master"],
	] as const)(
		"emits a playable HLS URL for %s recordings",
		(sourceType, type) => {
			const urls = getShareVideoUrls({
				videoId: "video123",
				sourceType,
				webUrl: "https://cap.so",
			});

			expect(urls.streamUrl).toContain(`videoType=${type}`);
			expect(urls.streamContentType).toBe("application/vnd.apple.mpegurl");
			if (sourceType === "desktopSegments") {
				expect(urls.streamUrl).toContain("requireComplete=1");
			}
		},
	);
});
