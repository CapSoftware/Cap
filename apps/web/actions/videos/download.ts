"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { videoEdits, videos, videoUploads } from "@cap/database/schema";
import {
	findStoredScreenshotKey,
	makeCurrentUser,
	Storage,
	VideosPolicy,
} from "@cap/web-backend";
import { CurrentUser, Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Effect, Option } from "effect";
import { runPromise } from "@/lib/server";
import {
	capValidityToLinkExpiry,
	DEFAULT_SIGNED_URL_EXPIRES_SECONDS,
} from "@/lib/signed-url-validity";
import {
	resolveVideoDownloadAccess,
	type VideoDownloadVariant,
} from "@/lib/video-download-access";
import { decodeStorageVideo } from "@/lib/video-storage";

export type { VideoDownloadVariant };
export type VideoDownloadInfo =
	| {
			success: true;
			downloadUrl: string;
			filename: string;
	  }
	| {
			success: false;
			error: string;
	  };

export async function downloadVideo(videoId: Video.VideoId) {
	const user = await getCurrentUser();

	if (!user || !videoId) {
		throw new Error("Missing required data for downloading video");
	}

	const userId = user.id;
	const query = await db().select().from(videos).where(eq(videos.id, videoId));

	if (query.length === 0) {
		throw new Error("Video not found");
	}

	const video = query[0];
	if (!video) {
		throw new Error("Video not found");
	}

	if (video.ownerId !== userId) {
		throw new Error("You don't have permission to download this video");
	}

	try {
		const videoKey = `${video.ownerId}/${videoId}/result.mp4`;

		const downloadUrl = await Effect.gen(function* () {
			const [bucket] = yield* Storage.getAccessForVideo(
				decodeStorageVideo(video),
			);
			return yield* bucket.getSignedObjectUrl(videoKey);
		}).pipe(runPromise);

		return {
			success: true,
			downloadUrl,
			filename: `${video.name}.mp4`,
		};
	} catch (error) {
		console.error("Error generating download URL:", error);
		if (error instanceof Error) {
			throw new Error(error.message);
		}
		throw new Error("Failed to generate download URL");
	}
}

export async function getVideoDownloadInfo(
	videoId: Video.VideoId,
	variant: VideoDownloadVariant = "current",
): Promise<VideoDownloadInfo> {
	const user = await getCurrentUser();
	if (!videoId) {
		throw new Error("Missing required data for downloading video");
	}

	const [video] = await db()
		.select()
		.from(videos)
		.where(eq(videos.id, videoId));

	if (!video) {
		throw new Error(
			user ? "Video not found" : "Missing required data for downloading video",
		);
	}

	const viewer = Option.fromNullable(user).pipe(Option.map(makeCurrentUser));
	const access = await resolveVideoDownloadAccess({ viewer, video, variant });

	if (access === "rate_limited") {
		return {
			success: false,
			error: "Too many downloads. Please wait a moment and try again.",
		};
	}

	if (access === "denied") {
		throw new Error(
			user
				? "You don't have permission to download this video"
				: "Missing required data for downloading video",
		);
	}

	// A screenshot is one stored image, not a recording: no upload phases, no
	// MP4 and no original. Viewers are already denied above.
	if (video.isScreenshot) {
		return getScreenshotDownloadInfo(video, viewer);
	}

	if (variant === "current") {
		const [activeUpload] = await db()
			.select({ phase: videoUploads.phase })
			.from(videoUploads)
			.where(eq(videoUploads.videoId, videoId));

		if (video.source?.type === "desktopSegments") {
			return {
				success: false,
				error: "Video is still processing. Try again once it has finished.",
			};
		}

		if (activeUpload && activeUpload.phase !== "complete") {
			return {
				success: false,
				error:
					activeUpload.phase === "error"
						? "Video processing failed before the MP4 was ready."
						: "Video is still processing. Try again once it has finished.",
			};
		}
	}

	// Viewers who are not members only get the published MP4, the same rule the
	// dashboard download applies. Older HLS caps have no published MP4, and their
	// result.mp4 is not what the share page plays.
	if (
		access === "viewer" &&
		!(
			Video.Video.getSource(decodeStorageVideo(video)) instanceof
			Video.Mp4Source
		)
	) {
		return {
			success: false,
			error: "Video file is not available for download yet.",
		};
	}

	let downloadKey = `${video.ownerId}/${videoId}/result.mp4`;
	let filename = `${video.name}.mp4`;

	if (variant === "original") {
		const [existingEdit] = await db()
			.select({ sourceKey: videoEdits.sourceKey })
			.from(videoEdits)
			.where(eq(videoEdits.videoId, videoId));

		if (!existingEdit) {
			return {
				success: false,
				error: "Original video is no longer available.",
			};
		}

		downloadKey = existingEdit.sourceKey;
		filename = `${video.name} (original).mp4`;
	}

	try {
		const viewerIsOwner = Option.exists(
			viewer,
			(current) => current.id === video.ownerId,
		);
		const decodedVideo = decodeStorageVideo(video);
		if (variant === "current") {
			const source = Video.Video.getSource(decodedVideo);
			if (source instanceof Video.Mp4Source) {
				downloadKey = source.getFileKey();
			}
		}
		const downloadUrl = await Effect.gen(function* () {
			const videosPolicy = yield* VideosPolicy;
			yield* videosPolicy.canViewLoaded(
				decodedVideo,
				Option.fromNullable(video.password),
			);
			const viewerHasMemberAccess =
				!viewerIsOwner &&
				video.linkExpiresAt instanceof Date &&
				video.linkExpiryAction !== "delete" &&
				Option.isSome(viewer)
					? yield* videosPolicy.hasExplicitMemberAccess(decodedVideo)
					: false;
			const validity = capValidityToLinkExpiry(
				{ expiresIn: DEFAULT_SIGNED_URL_EXPIRES_SECONDS },
				{
					linkExpiresAt: video.linkExpiresAt,
					linkExpiryAction: video.linkExpiryAction,
					viewerIsOwner,
					viewerHasMemberAccess,
				},
			);
			if (!validity) return "expired" as const;
			const [bucket] = yield* Storage.getAccessForVideo(decodedVideo);
			const exists = yield* bucket.headObject(downloadKey).pipe(
				Effect.as(true),
				Effect.catchAll(() => Effect.succeed(false)),
			);
			if (!exists) return null;
			return yield* video.linkExpiresAt &&
			!viewerIsOwner &&
			!viewerHasMemberAccess
				? bucket.getSignedDownloadUrl(downloadKey, filename, validity)
				: bucket.getSignedDownloadUrl(downloadKey, filename);
		}).pipe(
			(effect) =>
				Option.isSome(viewer)
					? Effect.provideService(effect, CurrentUser, viewer.value)
					: effect,
			runPromise,
		);

		if (downloadUrl === "expired") {
			return {
				success: false,
				error: "This shareable link has expired.",
			};
		}

		if (!downloadUrl) {
			return {
				success: false,
				error:
					variant === "original"
						? "Original video is no longer available."
						: "Video file is not available for download yet.",
			};
		}

		return { success: true as const, downloadUrl, filename };
	} catch (error) {
		console.error("Error generating download URL:", error);
		return {
			success: false,
			error: "Failed to prepare the video download.",
		};
	}
}

async function getScreenshotDownloadInfo(
	video: typeof videos.$inferSelect,
	viewer: Option.Option<CurrentUser["Type"]>,
): Promise<VideoDownloadInfo> {
	try {
		const viewerIsOwner = Option.exists(
			viewer,
			(current) => current.id === video.ownerId,
		);
		const decodedVideo = decodeStorageVideo(video);
		const download = await Effect.gen(function* () {
			const videosPolicy = yield* VideosPolicy;
			yield* videosPolicy.canViewLoaded(
				decodedVideo,
				Option.fromNullable(video.password),
			);
			const viewerHasMemberAccess =
				!viewerIsOwner &&
				video.linkExpiresAt instanceof Date &&
				video.linkExpiryAction !== "delete" &&
				Option.isSome(viewer)
					? yield* videosPolicy.hasExplicitMemberAccess(decodedVideo)
					: false;
			const validity = capValidityToLinkExpiry(
				{ expiresIn: DEFAULT_SIGNED_URL_EXPIRES_SECONDS },
				{
					linkExpiresAt: video.linkExpiresAt,
					linkExpiryAction: video.linkExpiryAction,
					viewerIsOwner,
					viewerHasMemberAccess,
				},
			);
			if (!validity) return "expired" as const;
			const [bucket] = yield* Storage.getAccessForVideo(decodedVideo);
			const key = yield* findStoredScreenshotKey(
				bucket,
				`${video.ownerId}/${video.id}/`,
			);
			if (!key) return null;
			const extension = key.split(".").pop()?.toLowerCase() || "png";
			const filename = `${video.name}.${extension}`;
			const downloadUrl = yield* video.linkExpiresAt &&
			!viewerIsOwner &&
			!viewerHasMemberAccess
				? bucket.getSignedDownloadUrl(key, filename, validity)
				: bucket.getSignedDownloadUrl(key, filename);
			return { downloadUrl, filename };
		}).pipe(
			(effect) =>
				Option.isSome(viewer)
					? Effect.provideService(effect, CurrentUser, viewer.value)
					: effect,
			runPromise,
		);

		if (download === "expired") {
			return { success: false, error: "This shareable link has expired." };
		}

		if (!download) {
			return { success: false, error: "Image is not available to download." };
		}
		return { success: true, ...download };
	} catch (error) {
		console.error("Error generating screenshot download URL:", error);
		return { success: false, error: "Failed to prepare the image download." };
	}
}
