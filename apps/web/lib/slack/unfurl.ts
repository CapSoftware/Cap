import { Video } from "@cap/web-domain";
import { parseCapShareUrl } from "@/lib/oembed";
import { formatClock } from "@/lib/player-time";
import {
	getPublicShareVideo,
	type PublicShareVideo,
} from "@/lib/public-share-video";
import { buildVideoOgImageUrl } from "@/lib/share-video-metadata";
import { sendSlackUnfurl } from "./client";
import {
	deleteSlackInstallationByTeamId,
	getSlackInstallationToken,
} from "./installations";

type SlackLink = {
	domain: string;
	url: string;
};

export type SlackLinkSharedEvent = {
	type: "link_shared";
	channel: string;
	message_ts: string;
	unfurl_id?: string;
	source?: string;
	links: SlackLink[];
};

export type SlackEventPayload =
	| {
			type: "event_callback";
			team_id: string;
			event_id?: string;
			event: SlackLinkSharedEvent | { type: "app_uninstalled" };
	  }
	| {
			type: "url_verification";
			challenge: string;
	  };

const truncate = (value: string, maxLength: number) =>
	Array.from(value).slice(0, maxLength).join("");

const formatDuration = (duration: number | null) => {
	if (!duration || duration <= 0) return "Watch this recording on Cap";
	return `Watch this ${formatClock(Math.round(duration))} recording on Cap`;
};

export const buildSlackVideoBlock = ({
	video,
	shareUrl,
	webUrl,
}: {
	video: PublicShareVideo;
	shareUrl: string;
	webUrl: string;
}) => {
	const title = truncate(video.name.trim() || "Cap recording", 199);
	const embedUrl = new URL(`/embed/${video.id}`, webUrl);
	embedUrl.searchParams.set("autoplay", "true");
	embedUrl.searchParams.set("slack", "true");
	const thumbnailUrl = buildVideoOgImageUrl({
		videoId: video.id,
		webUrl,
		thumbnailVersion: video.thumbnailVersion,
	});

	return {
		type: "video",
		title: {
			type: "plain_text",
			text: title,
			emoji: true,
		},
		title_url: shareUrl,
		description: {
			type: "plain_text",
			text: formatDuration(video.duration),
			emoji: true,
		},
		video_url: embedUrl.toString(),
		alt_text: truncate(`Watch ${video.name}`, 200),
		thumbnail_url: thumbnailUrl,
		provider_name: "Cap",
		...(video.ownerName ? { author_name: truncate(video.ownerName, 49) } : {}),
	};
};

export const buildSlackScreenshotBlock = ({
	video,
	webUrl,
}: {
	video: PublicShareVideo;
	webUrl: string;
}) => ({
	type: "image",
	title: {
		type: "plain_text",
		text: truncate(video.name.trim() || "Cap screenshot", 199),
		emoji: true,
	},
	image_url: buildVideoOgImageUrl({
		videoId: video.id,
		webUrl,
		thumbnailVersion: video.thumbnailVersion,
	}),
	alt_text: truncate(video.name.trim() || "Cap screenshot", 200),
});

const isRecord = (value: unknown): value is Record<string, unknown> =>
	Boolean(value) && typeof value === "object" && !Array.isArray(value);

export const parseSlackEventPayload = (
	value: unknown,
): SlackEventPayload | null => {
	if (!isRecord(value) || typeof value.type !== "string") return null;
	if (
		value.type === "url_verification" &&
		typeof value.challenge === "string"
	) {
		return { type: "url_verification", challenge: value.challenge };
	}
	if (
		value.type !== "event_callback" ||
		typeof value.team_id !== "string" ||
		!isRecord(value.event) ||
		typeof value.event.type !== "string"
	) {
		return null;
	}
	if (value.event.type === "app_uninstalled") {
		return {
			type: "event_callback",
			team_id: value.team_id,
			event_id: typeof value.event_id === "string" ? value.event_id : undefined,
			event: { type: "app_uninstalled" },
		};
	}
	if (
		value.event.type !== "link_shared" ||
		typeof value.event.channel !== "string" ||
		typeof value.event.message_ts !== "string" ||
		!Array.isArray(value.event.links)
	) {
		return null;
	}

	const links = value.event.links
		.filter(isRecord)
		.filter(
			(link): link is SlackLink =>
				typeof link.domain === "string" && typeof link.url === "string",
		);
	if (links.length === 0) return null;

	return {
		type: "event_callback",
		team_id: value.team_id,
		event_id: typeof value.event_id === "string" ? value.event_id : undefined,
		event: {
			type: "link_shared",
			channel: value.event.channel,
			message_ts: value.event.message_ts,
			unfurl_id:
				typeof value.event.unfurl_id === "string"
					? value.event.unfurl_id
					: undefined,
			source:
				typeof value.event.source === "string" ? value.event.source : undefined,
			links,
		},
	};
};

type ProcessSlackEventDependencies = {
	deleteInstallation: typeof deleteSlackInstallationByTeamId;
	getInstallationToken: typeof getSlackInstallationToken;
	getVideo: typeof getPublicShareVideo;
	sendUnfurl: typeof sendSlackUnfurl;
};

const defaultDependencies: ProcessSlackEventDependencies = {
	deleteInstallation: deleteSlackInstallationByTeamId,
	getInstallationToken: getSlackInstallationToken,
	getVideo: getPublicShareVideo,
	sendUnfurl: sendSlackUnfurl,
};

export const processSlackEvent = async ({
	payload,
	webUrl,
	dependencies = defaultDependencies,
}: {
	payload: Exclude<SlackEventPayload, { type: "url_verification" }>;
	webUrl: string;
	dependencies?: ProcessSlackEventDependencies;
}) => {
	if (payload.event.type === "app_uninstalled") {
		await dependencies.deleteInstallation(payload.team_id);
		return;
	}

	const token = await dependencies.getInstallationToken(payload.team_id);
	if (!token) return;

	const uniqueLinks = [
		...new Map(payload.event.links.map((link) => [link.url, link])).values(),
	].slice(0, 5);
	// A failed lookup must not suppress unfurls for other links in the event.
	const resolved = await Promise.allSettled(
		uniqueLinks.map(async (link) => {
			const videoId = parseCapShareUrl(link.url);
			if (!videoId) return null;
			const video = await dependencies.getVideo(Video.VideoId.make(videoId));
			if (!video) return null;
			const shareUrl = new URL(`/s/${video.id}`, webUrl).toString();
			const blocks: unknown[] = [
				video.isScreenshot
					? buildSlackScreenshotBlock({ video, webUrl })
					: buildSlackVideoBlock({ video, shareUrl, webUrl }),
			];
			return [
				link.url,
				{
					blocks,
				},
			] as const;
		}),
	);
	// A rejected lookup is different from an inaccessible video (which returns
	// null). Retain an error trail while allowing the other links to unfurl.
	for (const [index, result] of resolved.entries()) {
		if (result.status === "rejected") {
			const link = uniqueLinks[index];
			console.warn("Slack unfurl video lookup failed", {
				videoId: link ? parseCapShareUrl(link.url) : null,
				error: result.reason,
			});
		}
	}
	const unfurls = Object.fromEntries(
		resolved.flatMap((result) =>
			result.status === "fulfilled" && result.value !== null
				? [result.value]
				: [],
		),
	);
	if (Object.keys(unfurls).length === 0) return;

	await dependencies.sendUnfurl({
		token,
		event: {
			channel: payload.event.channel,
			messageTs: payload.event.message_ts,
			unfurlId: payload.event.unfurl_id,
			source: payload.event.source,
		},
		unfurls,
	});
};
