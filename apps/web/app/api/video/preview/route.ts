import {
	provideOptionalAuth,
	Storage,
	Videos,
	VideosPolicy,
} from "@cap/web-backend";
import { CurrentUser, Video } from "@cap/web-domain";
import { Effect, Option } from "effect";
import { type NextRequest, NextResponse } from "next/server";
import { ensureLoomPreviewGif } from "@/lib/loom-preview-gif";
import { runPromise } from "@/lib/server";
import {
	capValidityToLinkExpiry,
	unwrapOptionalValue,
} from "@/lib/signed-url-validity";

export const dynamic = "force-dynamic";
export const maxDuration = 120;

const PREVIEW_GIF_EXPIRES_SECONDS = 60 * 60;

function getPreviewGifKey(ownerId: string, videoId: string) {
	return `${ownerId}/${videoId}/preview/animated-preview.gif`;
}

function getFallbackResponse(request: NextRequest, videoId: string) {
	if (request.nextUrl.searchParams.get("fallback") !== "og") {
		return new NextResponse(null, { status: 404 });
	}

	const fallbackUrl = new URL("/api/video/og", request.url);
	fallbackUrl.searchParams.set("videoId", videoId);
	const response = NextResponse.redirect(fallbackUrl, 302);
	response.headers.set("Cache-Control", "private, no-store, max-age=0");
	return response;
}

export async function GET(request: NextRequest) {
	const rawVideoId = request.nextUrl.searchParams.get("videoId");
	if (!rawVideoId) {
		return new NextResponse(null, { status: 400 });
	}

	const videoId = Video.VideoId.make(rawVideoId);
	let preview: { url: string; noStore: boolean } | null;
	try {
		preview = await Effect.gen(function* () {
			const videos = yield* Videos;
			const maybeVideo = yield* videos.getByIdForViewing(videoId);
			if (Option.isNone(maybeVideo)) return null;

			const [video] = maybeVideo.value;
			const viewer = yield* Effect.serviceOption(CurrentUser);
			const viewerIsOwner = Option.exists(
				viewer,
				(user) => user.id === video.ownerId,
			);
			const linkExpiresAt = unwrapOptionalValue(video.linkExpiresAt);
			const linkExpiryAction = unwrapOptionalValue(video.linkExpiryAction);
			let viewerHasMemberAccess = false;
			if (
				!viewerIsOwner &&
				linkExpiresAt !== null &&
				linkExpiryAction !== "delete" &&
				Option.isSome(viewer)
			) {
				const videosPolicy = yield* VideosPolicy;
				viewerHasMemberAccess =
					yield* videosPolicy.hasExplicitMemberAccess(video);
			}
			const validity = capValidityToLinkExpiry(
				{ expiresIn: PREVIEW_GIF_EXPIRES_SECONDS },
				{
					linkExpiresAt,
					linkExpiryAction,
					viewerIsOwner,
					viewerHasMemberAccess,
				},
			);
			if (!validity) return null;

			const [bucket] = yield* Storage.getAccessForVideo(video);
			const previewKey = getPreviewGifKey(video.ownerId, video.id);
			const hasPreview = yield* bucket.headObject(previewKey).pipe(
				Effect.as(true),
				Effect.catchAll(() => Effect.succeed(false)),
			);

			if (
				!hasPreview &&
				!(
					request.nextUrl.searchParams.get("fallback") !== "og" &&
					(yield* ensureLoomPreviewGif(video, bucket, previewKey))
				)
			)
				return null;

			const url = yield* bucket.getSignedObjectUrl(previewKey, validity);
			const noStore =
				!video.public ||
				linkExpiresAt !== null ||
				unwrapOptionalValue(video.linkExpiredAt) !== null;
			return { url, noStore };
		}).pipe(provideOptionalAuth, runPromise);
	} catch (error) {
		console.warn("[video/preview] Failed to resolve preview GIF:", error);
		return new NextResponse(null, { status: 404 });
	}

	if (!preview) {
		return getFallbackResponse(request, rawVideoId);
	}

	const response = NextResponse.redirect(preview.url, 302);
	response.headers.set(
		"Cache-Control",
		preview.noStore ? "private, no-store, max-age=0" : "public, max-age=300",
	);
	return response;
}

export const HEAD = GET;
