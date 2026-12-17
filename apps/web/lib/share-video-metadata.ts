import type { Metadata } from "next";

const PLAYER_WIDTH = 1280;
const PLAYER_HEIGHT = 720;

export type ShareVideoSourceType =
	| "MediaConvert"
	| "local"
	| "desktopMP4"
	| "desktopSegments"
	| "webMP4";

export type ShareVideoMetadataInput = {
	videoId: string;
	name: string;
	sourceType: ShareVideoSourceType;
	webUrl: string;
	width: number | null;
	height: number | null;
	/**
	 * Two surfaces only answer on the default Cap origin: `proxy.ts` redirects
	 * `/embed/` away from a custom domain, and `parseCapShareUrl` accepts share
	 * URLs on `cap.so`, `cap.link`, and the configured web host, so `/api/oembed`
	 * rejects an unrelated custom domain `url`. Defaults to `webUrl`.
	 */
	canonicalWebUrl?: string;
	advertiseIframelyPlayer?: boolean;
	thumbnailVersion?: string | null;
};

export const buildVideoOgImageUrl = ({
	videoId,
	webUrl,
	thumbnailVersion,
}: {
	videoId: string;
	webUrl: string;
	thumbnailVersion?: string | null;
}) => {
	const url = new URL("/api/video/og", webUrl);
	url.searchParams.set("videoId", videoId);
	if (thumbnailVersion) url.searchParams.set("v", thumbnailVersion);
	return url.toString();
};

export const getShareVideoUrls = ({
	videoId,
	sourceType,
	webUrl,
	canonicalWebUrl = webUrl,
	thumbnailVersion,
}: Pick<
	ShareVideoMetadataInput,
	"videoId" | "sourceType" | "webUrl" | "canonicalWebUrl" | "thumbnailVersion"
>) => {
	const shareUrl = new URL(`/s/${videoId}`, webUrl).toString();
	const canonicalShareUrl = new URL(
		`/s/${videoId}`,
		canonicalWebUrl,
	).toString();
	const playerUrl = new URL(`/embed/${videoId}`, canonicalWebUrl).toString();
	const streamUrl = new URL("/api/playlist", webUrl);
	streamUrl.searchParams.set("videoId", videoId);
	let streamContentType = "application/vnd.apple.mpegurl";
	if (sourceType === "desktopMP4" || sourceType === "webMP4") {
		streamUrl.searchParams.set("videoType", "mp4");
		streamContentType = "video/mp4";
	} else if (sourceType === "desktopSegments") {
		streamUrl.searchParams.set("videoType", "segments-master");
		streamUrl.searchParams.set("requireComplete", "1");
	} else {
		streamUrl.searchParams.set("videoType", "master");
	}
	const previewImageUrl = new URL("/api/video/preview", webUrl);
	previewImageUrl.searchParams.set("videoId", videoId);
	previewImageUrl.searchParams.set("fallback", "og");
	const ogImageUrl = buildVideoOgImageUrl({
		videoId,
		webUrl,
		thumbnailVersion,
	});
	const oEmbedUrl = new URL("/api/oembed", canonicalWebUrl);
	oEmbedUrl.searchParams.set("url", canonicalShareUrl);
	oEmbedUrl.searchParams.set("format", "json");

	return {
		shareUrl,
		playerUrl,
		streamUrl: streamUrl.toString(),
		streamContentType,
		previewImageUrl: previewImageUrl.toString(),
		ogImageUrl,
		oEmbedUrl: oEmbedUrl.toString(),
	};
};

export const buildShareVideoMetadata = ({
	videoId,
	name,
	sourceType,
	webUrl,
	canonicalWebUrl,
	advertiseIframelyPlayer = false,
	width,
	height,
	thumbnailVersion,
}: ShareVideoMetadataInput): Metadata => {
	const urls = getShareVideoUrls({
		videoId,
		sourceType,
		webUrl,
		canonicalWebUrl,
		thumbnailVersion,
	});
	const ogImage = {
		url: urls.ogImageUrl,
		width: 1200,
		height: 630,
		type: "image/png",
	};
	const title = `${name} | Cap Recording`;
	const description = "Watch this video on Cap";
	const hasDimensions =
		width != null && height != null && width > 0 && height > 0;
	const playerWidth = hasDimensions ? width : PLAYER_WIDTH;
	const playerHeight = hasDimensions ? height : PLAYER_HEIGHT;

	return {
		title,
		description,
		...(advertiseIframelyPlayer
			? {
					icons: {
						other: [
							{
								rel: "iframely player",
								url: urls.playerUrl,
								type: "text/html",
								media: `(aspect-ratio: ${playerWidth}/${playerHeight})`,
							},
						],
					},
				}
			: {}),
		alternates: {
			canonical: urls.shareUrl,
			types: {
				"application/json+oembed": [
					{
						title,
						url: urls.oEmbedUrl,
					},
				],
			},
		},
		openGraph: {
			type: "video.other",
			url: urls.shareUrl,
			siteName: "Cap",
			title,
			description,
			ttl: 300,
			images: thumbnailVersion
				? [ogImage]
				: [
						{
							url: urls.previewImageUrl,
							width: 480,
							height: 270,
							type: "image/gif",
						},
						ogImage,
					],
			videos: [
				{
					url: urls.streamUrl,
					secureUrl: urls.streamUrl,
					width: playerWidth,
					height: playerHeight,
					type: urls.streamContentType,
				},
			],
		},
		twitter: {
			card: "player",
			title,
			description,
			images: thumbnailVersion
				? [urls.ogImageUrl]
				: [urls.previewImageUrl, urls.ogImageUrl],
			players: {
				playerUrl: urls.playerUrl,
				streamUrl: urls.streamUrl,
				width: playerWidth,
				height: playerHeight,
			},
		},
		other: {
			"twitter:player:stream:content_type": urls.streamContentType,
		},
	};
};

export const buildShareNoteMetadata = ({
	videoId,
	name,
	webUrl,
}: Pick<ShareVideoMetadataInput, "videoId" | "name" | "webUrl">): Metadata => {
	const shareUrl = new URL(`/s/${videoId}`, webUrl).toString();
	const ogImage = {
		url: buildVideoOgImageUrl({ videoId, webUrl }),
		width: 1200,
		height: 630,
		type: "image/png",
	};
	const title = `${name} | Cap`;
	const description = "Read this note on Cap";

	return {
		title,
		description,
		alternates: { canonical: shareUrl },
		openGraph: {
			title,
			description,
			url: shareUrl,
			type: "article",
			images: [ogImage],
		},
		twitter: {
			card: "summary_large_image",
			title,
			description,
			images: [ogImage.url],
		},
	};
};

export const buildShareScreenshotMetadata = ({
	videoId,
	name,
	webUrl,
	thumbnailVersion,
}: Pick<
	ShareVideoMetadataInput,
	"videoId" | "name" | "webUrl" | "thumbnailVersion"
>): Metadata => {
	const shareUrl = new URL(`/s/${videoId}`, webUrl).toString();
	const ogImageUrl = buildVideoOgImageUrl({
		videoId,
		webUrl,
		thumbnailVersion,
	});
	const title = `${name} | Cap Screenshot`;
	const description = "View this screenshot on Cap";

	return {
		title,
		description,
		alternates: { canonical: shareUrl },
		openGraph: {
			type: "website",
			url: shareUrl,
			siteName: "Cap",
			title,
			description,
			ttl: 300,
			images: [
				{ url: ogImageUrl, width: 1200, height: 630, type: "image/png" },
			],
		},
		twitter: {
			card: "summary_large_image",
			title,
			description,
			images: [ogImageUrl],
		},
	};
};
