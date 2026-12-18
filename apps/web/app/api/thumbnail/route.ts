import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { videos } from "@cap/database/schema";
import {
	findScreenshotObjectKey,
	provideOptionalAuth,
	Storage,
	VideosPolicy,
} from "@cap/web-backend";
import { getCustomThumbnailKey } from "@cap/web-backend/src/Storage/custom-thumbnail";
import { getPublishedRecordingThumbnailKey } from "@cap/web-backend/src/Storage/recording-output";
import { Policy, Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Effect, Exit } from "effect";
import type { NextRequest } from "next/server";
import * as EffectRuntime from "@/lib/server";
import { runPromise } from "@/lib/server";
import {
	capValidityToLinkExpiry,
	DEFAULT_SIGNED_URL_EXPIRES_SECONDS,
} from "@/lib/signed-url-validity";
import { decodeStorageVideo } from "@/lib/video-storage";
import { getHeaders } from "@/utils/helpers";

export async function GET(request: NextRequest) {
	const { searchParams } = request.nextUrl;
	const videoId = searchParams.get("videoId");
	const origin = request.headers.get("origin") as string;

	if (!videoId)
		return new Response(
			JSON.stringify({
				error: true,
				message: "userId or videoId not supplied",
			}),
			{
				status: 400,
				headers: getHeaders(origin),
			},
		);

	const id = Video.VideoId.make(videoId);

	// Gate on canView so private / password-protected videos' thumbnails are not
	// exposed to unauthorized callers (owner, org/space members, public videos
	// and password-protected videos with a valid cookie still pass).
	const exit = await Effect.gen(function* () {
		const videosPolicy = yield* VideosPolicy;
		return yield* Effect.promise(() =>
			db().select().from(videos).where(eq(videos.id, id)),
		).pipe(Policy.withPublicPolicy(videosPolicy.canView(id)));
	}).pipe(provideOptionalAuth, EffectRuntime.runPromiseExit);

	if (Exit.isFailure(exit))
		return new Response(
			JSON.stringify({ error: true, message: "Video not found" }),
			{
				status: 404,
				headers: getHeaders(origin),
			},
		);

	const [query] = exit.value;

	if (!query)
		return new Response(
			JSON.stringify({ error: true, message: "Video not found" }),
			{
				status: 404,
				headers: getHeaders(origin),
			},
		);

	const hasExpiry = query.linkExpiresAt instanceof Date;
	const viewer = hasExpiry ? await getCurrentUser().catch(() => null) : null;
	const viewerIsOwner = viewer?.id === query.ownerId;
	const viewerHasMemberAccess =
		hasExpiry &&
		!viewerIsOwner &&
		query.linkExpiryAction !== "delete" &&
		Boolean(viewer)
			? await Effect.gen(function* () {
					const videosPolicy = yield* VideosPolicy;
					return yield* videosPolicy.hasExplicitMemberAccess(query);
				})
					.pipe(provideOptionalAuth, EffectRuntime.runPromise)
					.catch(() => false)
			: false;
	const validity = hasExpiry
		? capValidityToLinkExpiry(
				{ expiresIn: DEFAULT_SIGNED_URL_EXPIRES_SECONDS },
				{
					linkExpiresAt: query.linkExpiresAt,
					linkExpiryAction: query.linkExpiryAction,
					viewerIsOwner,
					viewerHasMemberAccess,
				},
			)
		: undefined;
	if (validity === null) {
		return new Response(
			JSON.stringify({ error: true, message: "Video not found" }),
			{
				status: 404,
				headers: {
					...getHeaders(origin),
					"Cache-Control": "private, no-store, max-age=0",
				},
			},
		);
	}

	const video = decodeStorageVideo(query);

	const prefix = `${video.ownerId}/${video.id}/`;

	try {
		const [bucket] = await Storage.getAccessForVideo(video).pipe(runPromise);

		let thumbnailKey =
			getCustomThumbnailKey(query) ?? getPublishedRecordingThumbnailKey(video);
		if (!thumbnailKey) {
			const listResponse = await bucket
				.listObjects({ prefix })
				.pipe(runPromise);
			thumbnailKey =
				findScreenshotObjectKey(listResponse.Contents || []) ?? undefined;
		}

		if (!thumbnailKey)
			return new Response(
				JSON.stringify({
					error: true,
					message: "No thumbnail found for this video",
				}),
				{
					status: 404,
					headers: getHeaders(origin),
				},
			);

		const thumbnailUrl = await (validity
			? bucket.getSignedObjectUrl(thumbnailKey, validity)
			: bucket.getSignedObjectUrl(thumbnailKey)
		).pipe(runPromise);

		const headers: Record<string, string> = {
			...getHeaders(origin),
			...(query.linkExpiresAt || query.linkExpiredAt
				? { "Cache-Control": "private, no-store, max-age=0" }
				: {}),
		};

		return new Response(JSON.stringify({ screen: thumbnailUrl }), {
			status: 200,
			headers,
		});
	} catch (error) {
		return new Response(
			JSON.stringify({
				error: true,
				message: "Error generating thumbnail URL",
				details: error instanceof Error ? error.message : "Unknown error",
			}),
			{
				status: 500,
				headers: getHeaders(origin),
			},
		);
	}
}
