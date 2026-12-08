import { inspect } from "node:util";

import { db, updateIfDefined } from "@cap/database";
import * as Db from "@cap/database/schema";
import { userIsPro } from "@cap/utils";
import { Storage } from "@cap/web-backend";
import { isGoogleDriveStorageFull } from "@cap/web-backend/src/Storage/GoogleDrive";
import { isInternalRecordingKey } from "@cap/web-backend/src/Storage/recording-output";
import { Video } from "@cap/web-domain";
import { and, eq } from "drizzle-orm";
import { Effect } from "effect";
import { Hono } from "hono";
import { z } from "zod";
import { markFreePlanUploadOpen } from "@/lib/free-plan-measure";
import {
	isNonMediaRawUploadKey,
	nonMediaUploadMessage,
} from "@/lib/media-processing-policy";
import { runPromise } from "@/lib/server";
import { decodeStorageVideo } from "@/lib/video-storage";
import { isFromDesktopSemver, UPLOAD_PROGRESS_VERSION } from "@/utils/desktop";
import { stringOrNumberOptional } from "@/utils/zod";
import { zValidator } from "@/utils/zod-validator";
import { withAuth } from "../../utils";
import {
	hasDotSegment,
	isSignedUploadKey,
	parseVideoIdOrFileKey,
} from "../utils";

const decodeVideo = (video: typeof Db.videos.$inferSelect) =>
	decodeStorageVideo(video);

// Released desktop and CLI builds send no Content-Type, or send it twice, on
// these PUTs, so a signature covering it would reject their uploads.
const releasedClientPutSigning = { unsignedContentType: true } as const;

function contentTypeForSubpath(subpath: string): string {
	if (subpath.endsWith(".json")) return "application/json";
	if (subpath.endsWith(".mp4") || subpath.endsWith(".m4s")) return "video/mp4";
	if (subpath.endsWith(".jpg") || subpath.endsWith(".jpeg"))
		return "image/jpeg";
	if (subpath.endsWith(".png")) return "image/png";
	if (subpath.endsWith(".aac")) return "audio/aac";
	if (subpath.endsWith(".webm")) return "audio/webm";
	if (subpath.endsWith(".m3u8")) return "application/x-mpegURL";
	return "application/octet-stream";
}

const SCREENSHOT_IMAGE_KEY = /\/screenshot\/screen-capture\.(png|jpe?g)$/;

const screenshotUploadCacheControl = (
	video: { isScreenshot: boolean },
	fileKey: string,
) =>
	video.isScreenshot && SCREENSHOT_IMAGE_KEY.test(fileKey)
		? "no-cache"
		: undefined;

const SIGNED_UPLOAD_EXPIRES_SECONDS = 1800 + 60;

// A full Drive will not take more bytes until its owner frees space, so clients
// must stop instead of retrying. Desktop clients key off `code`.
const googleDriveStorageFull = {
	error:
		"Your Google Drive is full. Free up space in Google Drive, then try the upload again.",
	code: "google_drive_storage_full",
} as const;

const isFreePlanPlayableKey = (fileKey: string) =>
	fileKey.endsWith("/result.mp4") ||
	fileKey.includes("/raw-upload.") ||
	fileKey.endsWith(".m3u8");

export const app = new Hono().use(withAuth);

app.post(
	"/batch",
	zValidator(
		"json",
		z.object({
			videoId: z.string(),
			subpaths: z
				.array(
					z
						.string()
						.refine(
							(s) =>
								!s.includes("..") &&
								!s.startsWith("/") &&
								s.split("/")[0] !== ".recording",
							"Invalid subpath",
						),
				)
				.min(1)
				.max(50),
		}),
	),
	async (c) => {
		const user = c.get("user");
		const { videoId, subpaths } = c.req.valid("json");
		if (
			subpaths.some((subpath) => {
				const fileKey = `${user.id}/${videoId}/${subpath}`;
				return isNonMediaRawUploadKey(fileKey) || !isSignedUploadKey(fileKey);
			})
		) {
			return c.json({ error: nonMediaUploadMessage }, 400);
		}

		try {
			const [video] = await db()
				.select()
				.from(Db.videos)
				.where(eq(Db.videos.id, Video.VideoId.make(videoId)));

			if (!video || video.isNote)
				return c.json({ error: "Video not found" }, 404);
			if (video.ownerId !== user.id) return c.json({ error: "Forbidden" }, 403);
			const videoDomain = decodeVideo(video);

			const batch = await Effect.gen(function* () {
				const [bucket] = yield* Storage.getAccessForVideo(videoDomain);

				const entries = yield* Effect.all(
					subpaths.map((subpath) => {
						const fileKey = `${user.id}/${videoId}/${subpath}`;
						return bucket
							.createUploadTarget(fileKey, {
								contentType: contentTypeForSubpath(subpath),
								method: "put",
								...releasedClientPutSigning,
							})
							.pipe(Effect.map((upload) => [subpath, upload] as const));
					}),
					{ concurrency: "unbounded" },
				);

				const uploads = Object.fromEntries(entries);
				const urls = Object.fromEntries(
					entries.map(([subpath, upload]) => [subpath, upload.url]),
				);
				return { uploads, urls };
			}).pipe(runPromise);

			if (
				!video.isScreenshot &&
				!userIsPro(user) &&
				subpaths.some((subpath) =>
					isFreePlanPlayableKey(`${user.id}/${videoId}/${subpath}`),
				)
			)
				await markFreePlanUploadOpen(
					video.id,
					SIGNED_UPLOAD_EXPIRES_SECONDS,
				).catch((error) =>
					console.error("Could not mark the upload for measurement:", error),
				);

			return c.json(batch);
		} catch (error) {
			if (isGoogleDriveStorageFull(error)) {
				console.warn("Batch signed URL refused: Google Drive storage is full");
				return c.json(googleDriveStorageFull, 403);
			}
			console.error(
				"Batch signed URL generation failed:",
				inspect(error, { depth: null }),
			);
			return c.json({ error: "Internal server error" }, 500);
		}
	},
);

app.post(
	"/",
	zValidator(
		"json",
		z
			.object({
				method: z.union([z.literal("post"), z.literal("put")]).default("post"),
				durationInSecs: stringOrNumberOptional,
				width: stringOrNumberOptional,
				height: stringOrNumberOptional,
				fps: stringOrNumberOptional,
			})
			.and(
				z.union([
					// DEPRECATED
					z.object({ fileKey: z.string() }),
					z.object({ videoId: z.string(), subpath: z.string() }),
				]),
			),
	),
	async (c) => {
		const user = c.get("user");
		const { durationInSecs, width, height, fps, method, ...body } =
			c.req.valid("json");

		const fileKey = parseVideoIdOrFileKey(user.id, body);
		if (hasDotSegment(fileKey)) {
			return c.json({ error: "Invalid file path" }, 400);
		}
		if (isInternalRecordingKey(fileKey)) {
			return c.json({ error: "Recording snapshots are immutable" }, 403);
		}
		if (isNonMediaRawUploadKey(fileKey) || !isSignedUploadKey(fileKey)) {
			return c.json({ error: nonMediaUploadMessage }, 400);
		}
		const videoIdFromKey = fileKey.split("/")[1];
		const videoIdToUse = "videoId" in body ? body.videoId : videoIdFromKey;
		if (!videoIdToUse) return c.json({ error: "Video id not found" }, 400);

		try {
			const [video] = await db()
				.select()
				.from(Db.videos)
				.where(eq(Db.videos.id, Video.VideoId.make(videoIdToUse)));

			if (!video || video.isNote)
				return c.json({ error: "Video not found" }, 404);
			if (video.ownerId !== user.id) return c.json({ error: "Forbidden" }, 403);
			const videoDomain = decodeVideo(video);

			const contentType = fileKey.endsWith(".aac")
				? "audio/aac"
				: fileKey.endsWith(".webm")
					? "audio/webm"
					: fileKey.endsWith(".mp4") || fileKey.endsWith(".m4s")
						? "video/mp4"
						: fileKey.endsWith(".mp3")
							? "audio/mpeg"
							: fileKey.endsWith(".m3u8")
								? "application/x-mpegURL"
								: fileKey.endsWith(".json")
									? "application/json"
									: fileKey.endsWith(".jpg") || fileKey.endsWith(".jpeg")
										? "image/jpeg"
										: fileKey.endsWith(".png")
											? "image/png"
											: "video/mp2t";

			const data = await Effect.gen(function* () {
				const [bucket] = yield* Storage.getAccessForVideo(videoDomain);

				const Fields = {
					"x-amz-meta-userid": user.id,
					"x-amz-meta-duration": durationInSecs
						? durationInSecs.toString()
						: "",
				};

				const cacheControl = screenshotUploadCacheControl(video, fileKey);

				return yield* bucket.createUploadTarget(fileKey, {
					...(cacheControl ? { cacheControl } : {}),
					contentType,
					fields: Fields,
					method,
					...releasedClientPutSigning,
				});
			}).pipe(runPromise);

			console.log("Presigned URL created successfully");

			if (
				!video.isScreenshot &&
				!userIsPro(user) &&
				isFreePlanPlayableKey(fileKey)
			)
				await markFreePlanUploadOpen(
					video.id,
					SIGNED_UPLOAD_EXPIRES_SECONDS,
				).catch((error) =>
					console.error("Could not mark the upload for measurement:", error),
				);

			if (videoIdToUse) {
				const videoId = Video.VideoId.make(videoIdToUse);
				if (
					durationInSecs !== undefined ||
					width !== undefined ||
					height !== undefined ||
					fps !== undefined
				)
					await db()
						.update(Db.videos)
						.set({
							duration: updateIfDefined(durationInSecs, Db.videos.duration),
							width: updateIfDefined(width, Db.videos.width),
							height: updateIfDefined(height, Db.videos.height),
							fps: updateIfDefined(fps, Db.videos.fps),
						})
						.where(
							and(eq(Db.videos.id, videoId), eq(Db.videos.ownerId, user.id)),
						);

				const clientSupportsUploadProgress = isFromDesktopSemver(
					c.req,
					UPLOAD_PROGRESS_VERSION,
				);
				if (fileKey.endsWith("result.mp4") && clientSupportsUploadProgress)
					await db()
						.update(Db.videoUploads)
						.set({ mode: "singlepart" })
						.where(eq(Db.videoUploads.videoId, videoId));
			}

			if (data.type === "s3Post") {
				return c.json({
					presignedPostData: { url: data.url, fields: data.fields },
				});
			}
			return c.json({
				presignedPutData: {
					url: data.url,
					fields: {},
					headers: data.headers,
					type: data.type,
				},
			});
		} catch (s3Error) {
			if (isGoogleDriveStorageFull(s3Error)) {
				console.warn("Signed upload URL refused: Google Drive storage is full");
				return c.json(googleDriveStorageFull, 403);
			}
			console.error(
				"Signed upload URL generation failed:",
				inspect(s3Error, { depth: null }),
			);
			return c.json({ error: "Internal server error" }, 500);
		}
	},
);
