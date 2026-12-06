"use server";

import {
	CloudFrontClient,
	CreateInvalidationCommand,
} from "@aws-sdk/client-cloudfront";
import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { videos, videoUploads } from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { AwsCredentials, Storage } from "@cap/web-backend";
import { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Effect } from "effect";

import { retireDesktopRecordingJobForOutputReplacement } from "@/lib/desktop-recording-jobs";
import { createDesktopReuploadKey } from "@/lib/desktop-reupload-token";
import { MESSENGER_ADMIN_EMAIL } from "@/lib/messenger/constants";
import { runPromise } from "@/lib/server";
import { FINISHED_UPLOAD_CACHE_CONTROL } from "@/lib/upload-cache-control";
import { decodeStorageVideo } from "@/lib/video-storage";

async function requireAdmin() {
	const user = await getCurrentUser();
	if (!user || user.email !== MESSENGER_ADMIN_EMAIL) {
		throw new Error("Unauthorized");
	}
	return user;
}

async function getVideoOrThrow(videoId: string) {
	const [video] = await db()
		.select()
		.from(videos)
		.where(eq(videos.id, Video.VideoId.make(videoId)));

	if (!video) {
		throw new Error("Video not found");
	}
	return video;
}

export async function getVideoReplaceUploadUrl(videoId: string) {
	await requireAdmin();
	const video = await getVideoOrThrow(videoId);

	const fileKey = createDesktopReuploadKey(video);

	const [bucket] = await Storage.getAccessForVideo(decodeStorageVideo(video), {
		resolvePublishedOutput: false,
	}).pipe(runPromise);
	const presignedPostData = await bucket
		.getPresignedPostUrl(fileKey, {
			Fields: {
				"Content-Type": "video/mp4",
				"Cache-Control": FINISHED_UPLOAD_CACHE_CONTROL,
			},
			Expires: 1800,
		})
		.pipe(runPromise);

	return { fileKey, presignedPostData };
}

export async function invalidateVideoCache(videoId: string, outputKey: string) {
	await requireAdmin();
	const video = await getVideoOrThrow(videoId);
	const outputPrefix = `${video.ownerId}/${video.id}/.recording/outputs/reupload-`;
	if (
		!outputKey.startsWith(outputPrefix) ||
		!/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}\/result\.mp4$/.test(
			outputKey.slice(outputPrefix.length),
		)
	) {
		throw new Error("Invalid replacement recording key");
	}
	const [bucket] = await Storage.getAccessForVideo(decodeStorageVideo(video), {
		resolvePublishedOutput: false,
	}).pipe(runPromise);
	const head = await bucket.headObject(outputKey).pipe(runPromise);
	if (!head.ETag || !head.ContentLength || head.ContentLength <= 0) {
		throw new Error("Replacement recording has not finished uploading");
	}
	await db().transaction(async (tx) => {
		await retireDesktopRecordingJobForOutputReplacement(tx, {
			videoId: video.id,
			userId: video.ownerId,
		});
		const [lockedVideo] = await tx
			.select()
			.from(videos)
			.where(eq(videos.id, video.id))
			.for("update");
		if (
			!lockedVideo ||
			lockedVideo.ownerId !== video.ownerId ||
			lockedVideo.bucket !== video.bucket ||
			lockedVideo.storageIntegrationId !== video.storageIntegrationId
		) {
			throw new Error("Recording storage changed during replacement");
		}
		const metadata = { ...(lockedVideo.metadata ?? {}) };
		delete metadata.desktopRecordingUpload;
		await tx
			.update(videos)
			.set({
				metadata,
				source:
					lockedVideo.source.type === "webMP4"
						? { type: "webMP4", outputKey }
						: { type: "desktopMP4", outputKey },
			})
			.where(eq(videos.id, video.id));
		await tx.delete(videoUploads).where(eq(videoUploads.videoId, video.id));
	});

	if (video.bucket) {
		return;
	}

	const distributionId = serverEnv().CAP_CLOUDFRONT_DISTRIBUTION_ID;
	if (!distributionId) {
		return;
	}

	const cloudfront = new CloudFrontClient({
		region: serverEnv().CAP_AWS_REGION || "us-east-1",
		credentials: await runPromise(
			Effect.map(AwsCredentials, (c) => c.credentials),
		),
	});

	await cloudfront.send(
		new CreateInvalidationCommand({
			DistributionId: distributionId,
			InvalidationBatch: {
				CallerReference: `${Date.now()}`,
				Paths: {
					Quantity: 1,
					Items: [`/${video.ownerId}/${video.id}/*`],
				},
			},
		}),
	);
}
