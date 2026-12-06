import type { videos } from "@cap/database/schema";
import { Storage } from "@cap/web-backend";
import { type User, Video } from "@cap/web-domain";
import { Effect, Option, Schema } from "effect";
import { runPromise } from "@/lib/server";
import { playbackUrlValidity } from "@/lib/signed-url-validity";

type SharePlaybackVideo = Omit<
	typeof videos.$inferSelect,
	"folderId" | "password" | "settings" | "ownerId" | "archivedAt"
> & { owner: { id: User.UserId } };

export type SharePlaybackSource = {
	url: string;
	key: string;
	// Cap's own bucket, not a custom bucket or a storage integration.
	defaultStorage: boolean;
};

export const getSharePlaybackSource = (
	video: SharePlaybackVideo,
): Promise<SharePlaybackSource | null> =>
	Effect.gen(function* () {
		const loadedVideo = yield* Schema.decodeUnknown(Video.Video)({
			...video,
			ownerId: video.owner.id,
			bucketId: video.bucket,
			folderId: null,
			createdAt: video.createdAt.toISOString(),
			updatedAt: video.updatedAt.toISOString(),
		});
		const [bucket, customBucket] =
			yield* Storage.getAccessForVideo(loadedVideo);
		const source = Video.Video.getSource(loadedVideo);
		if (!(source instanceof Video.Mp4Source)) return null;
		const key = source.getFileKey();
		const url = yield* bucket.getSignedObjectUrl(key, playbackUrlValidity());
		return {
			url,
			key,
			defaultStorage:
				Option.isNone(customBucket) &&
				Option.isNone(loadedVideo.storageIntegrationId),
		};
	})
		.pipe(runPromise)
		.catch(() => null);

export const getCustomThumbnailUrl = (
	video: SharePlaybackVideo,
	key: string,
): Promise<string | null> =>
	Effect.gen(function* () {
		const loadedVideo = yield* Schema.decodeUnknown(Video.Video)({
			...video,
			ownerId: video.owner.id,
			bucketId: video.bucket,
			folderId: null,
			createdAt: video.createdAt.toISOString(),
			updatedAt: video.updatedAt.toISOString(),
		});
		const [bucket] = yield* Storage.getAccessForVideo(loadedVideo);
		return yield* bucket.getSignedObjectUrl(key);
	})
		.pipe(runPromise)
		.catch(() => null);

export const getSharePlaybackUrl = (video: SharePlaybackVideo) =>
	getSharePlaybackSource(video).then((source) => source?.url ?? null);

const AVC_LEVEL_5_2_MAX_FRAME_MACROBLOCKS = 36_864;

type HtmlPlaybackVideo = {
	width?: number | null;
	height?: number | null;
};

// iPadOS reports a desktop Safari user agent, so dimensions are the only
// server-side signal that a mislabelled stream is small enough for the
// client-side AVC level patch to repair. Explicitly mobile browsers and frames
// beyond the Level 5.2 ceiling still resolve playback after hydration.
export function canStartPlaybackInHtml(
	userAgent: string | null,
	video?: HtmlPlaybackVideo,
): boolean {
	if (!userAgent) return false;
	const ua = userAgent.toLowerCase();
	if (/iphone|ipod|ipad/.test(ua)) return false;
	const isDesktopSafari =
		ua.includes("macintosh") &&
		ua.includes("safari/") &&
		!/chrome\/|chromium\/|crios\/|fxios\/|edg\/|firefox\//.test(ua);
	if (!isDesktopSafari) return true;
	if (!video?.width || !video.height) return false;
	const macroblocks =
		Math.ceil(video.width / 16) * Math.ceil(video.height / 16);
	return macroblocks <= AVC_LEVEL_5_2_MAX_FRAME_MACROBLOCKS;
}
