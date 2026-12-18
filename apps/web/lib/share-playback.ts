import type { videos } from "@cap/database/schema";
import { Storage } from "@cap/web-backend";
import { type User, Video } from "@cap/web-domain";
import { Effect, Option, Schema } from "effect";
import { runPromise } from "@/lib/server";
import {
	capValidityToLinkExpiry,
	DEFAULT_SIGNED_URL_EXPIRES_SECONDS,
	playbackUrlValidity,
} from "@/lib/signed-url-validity";

type SharePlaybackVideo = Omit<
	typeof videos.$inferSelect,
	| "folderId"
	| "password"
	| "settings"
	| "ownerId"
	| "archivedAt"
	| "linkExpiresAt"
	| "linkExpiryAction"
	| "linkExpiredAt"
> & {
	owner: { id: User.UserId };
	linkExpiresAt?: Date | null;
	linkExpiryAction?: Video.LinkExpiryAction | null;
};

export type SharePlaybackSigningOptions = {
	viewerIsOwner?: boolean;
	viewerHasMemberAccess?: boolean;
};

export type SharePlaybackSource = {
	url: string;
	key: string;
	defaultStorage: boolean;
};

export const getSharePlaybackSource = (
	video: SharePlaybackVideo,
	options?: SharePlaybackSigningOptions,
): Promise<SharePlaybackSource | null> =>
	Effect.gen(function* () {
		const validity = capValidityToLinkExpiry(playbackUrlValidity(), {
			linkExpiresAt: video.linkExpiresAt,
			linkExpiryAction: video.linkExpiryAction,
			viewerIsOwner: options?.viewerIsOwner,
			viewerHasMemberAccess: options?.viewerHasMemberAccess,
		});
		if (!validity) return null;
		const loadedVideo = yield* Schema.decodeUnknown(Video.Video)({
			...video,
			ownerId: video.owner.id,
			bucketId: video.bucket,
			folderId: null,
			linkExpiresAt: video.linkExpiresAt
				? video.linkExpiresAt.toISOString()
				: null,
			linkExpiryAction: video.linkExpiryAction ?? null,
			createdAt: video.createdAt.toISOString(),
			updatedAt: video.updatedAt.toISOString(),
		});
		const [bucket, customBucket] =
			yield* Storage.getAccessForVideo(loadedVideo);
		const source = Video.Video.getSource(loadedVideo);
		if (!(source instanceof Video.Mp4Source)) return null;
		const key = source.getFileKey();
		const url = yield* bucket.getSignedObjectUrl(key, validity);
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
	options?: SharePlaybackSigningOptions,
): Promise<string | null> =>
	Effect.gen(function* () {
		const validity = capValidityToLinkExpiry(
			{ expiresIn: DEFAULT_SIGNED_URL_EXPIRES_SECONDS },
			{
				linkExpiresAt: video.linkExpiresAt,
				linkExpiryAction: video.linkExpiryAction,
				viewerIsOwner: options?.viewerIsOwner,
				viewerHasMemberAccess: options?.viewerHasMemberAccess,
			},
		);
		if (!validity) return null;
		const loadedVideo = yield* Schema.decodeUnknown(Video.Video)({
			...video,
			ownerId: video.owner.id,
			bucketId: video.bucket,
			folderId: null,
			linkExpiresAt: video.linkExpiresAt
				? video.linkExpiresAt.toISOString()
				: null,
			linkExpiryAction: video.linkExpiryAction ?? null,
			createdAt: video.createdAt.toISOString(),
			updatedAt: video.updatedAt.toISOString(),
		});
		const [bucket] = yield* Storage.getAccessForVideo(loadedVideo);
		return yield* bucket.getSignedObjectUrl(key, validity);
	})
		.pipe(runPromise)
		.catch(() => null);

export const getSharePlaybackUrl = (
	video: SharePlaybackVideo,
	options?: SharePlaybackSigningOptions,
) =>
	getSharePlaybackSource(video, options).then((source) => source?.url ?? null);

// iOS Safari may need the player to rewrite an MP4's AVC level before it can
// decode it, and iPadOS reports a desktop Safari user agent. Those browsers
// keep resolving the source after hydration, where that check runs first.
export function canStartPlaybackInHtml(userAgent: string | null): boolean {
	if (!userAgent) return false;
	const ua = userAgent.toLowerCase();
	if (/iphone|ipod|ipad/.test(ua)) return false;
	const isDesktopSafari =
		ua.includes("macintosh") &&
		ua.includes("safari/") &&
		!/chrome\/|chromium\/|crios\/|fxios\/|edg\/|firefox\//.test(ua);
	return !isDesktopSafari;
}
