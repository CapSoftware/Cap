import { db } from "@cap/database";
import { users, videos, videoUploads } from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { Storage } from "@cap/web-backend/src/Storage/index";
import { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Effect, Option } from "effect";
import { FatalError, sleep } from "workflow";
import { isAiGenerationEnabledForUser } from "@/lib/ai-generation-entitlement";
import {
	FREE_PLAN_DURATION_WEBHOOK_PARAM,
	freePlanDurationExceededMessage,
	getFreePlanDurationLimit,
	isFreePlanDurationError,
} from "@/lib/free-plan-duration";
import { getMediaProcessingRejection } from "@/lib/media-processing-policy";
import {
	createMediaServerCapacityError,
	isMediaServerCapacityError,
} from "@/lib/media-server-backpressure";
import {
	isPrefetchFinal,
	isPrefetchSettled,
	type ProgressiveArm,
	progressiveArm,
	progressivePrefetchKeys,
} from "@/lib/progressive-processing";
import { transcribeVideo } from "@/lib/transcribe";
import { decodeStorageVideo } from "@/lib/video-storage";
import { runWorkflowPromise } from "@/lib/workflow-runtime";
import {
	type ProcessedVideoMetadata,
	VideoProcessingFailedError,
	waitForVideoProcessing,
} from "./video-processing-status";

interface ProcessVideoWorkflowPayload {
	videoId: string;
	userId: string;
	rawFileKey: string;
	bucketId: string | null;
	prefetchToken?: string;
}

interface VideoProcessingResult {
	success: boolean;
	message: string;
	metadata?: {
		duration: number;
		width: number;
		height: number;
		fps: number;
	};
}

const PREFETCH_SETTLE_CHECKS = 20;
const PREFETCH_STOP_CHECKS = 12;
const PREFETCH_STORAGE_TIMEOUT = "5 seconds";

function getValidDuration(duration: number) {
	return Number.isFinite(duration) && duration > 0 ? duration : undefined;
}

export async function processVideoWorkflow(
	payload: ProcessVideoWorkflowPayload,
): Promise<VideoProcessingResult> {
	"use workflow";

	const { videoId, userId, rawFileKey, bucketId, prefetchToken } = payload;

	try {
		await validateProcessingRequest(videoId, rawFileKey);

		let metadata: ProcessedVideoMetadata;
		for (let processingAttempt = 0; ; processingAttempt++) {
			let capacityRetryCount = 0;
			while (true) {
				try {
					await processVideoOnMediaServer(
						videoId,
						userId,
						rawFileKey,
						bucketId,
						prefetchToken,
					);
					break;
				} catch (error) {
					if (!isMediaServerCapacityError(error)) throw error;
					await markVideoWaitingForCapacity(videoId);
					await sleep(`${Math.min(120, 15 + capacityRetryCount * 15)}s`);
					capacityRetryCount++;
				}
			}
			try {
				metadata = await waitForVideoProcessing(videoId);
				break;
			} catch (error) {
				if (
					!(error instanceof VideoProcessingFailedError) ||
					processingAttempt >= 2
				) {
					throw error;
				}
				await markVideoWaitingForCapacity(videoId);
				await sleep(15_000 * (processingAttempt + 1));
			}
		}

		await saveMetadataAndComplete(videoId, metadata);

		const outputKey = `${userId}/${videoId}/result.mp4`;
		if (rawFileKey !== outputKey) {
			await cleanupRawUpload(videoId, rawFileKey);
		}

		await queueProcessedVideoTranscription(videoId);

		if (prefetchToken)
			await cleanupPrefetchFiles(videoId, rawFileKey, prefetchToken, true);

		return {
			success: true,
			message: "Video processing completed",
			metadata,
		};
	} catch (error) {
		const errorMessage = error instanceof Error ? error.message : String(error);
		try {
			await setProcessingError(videoId, errorMessage);
		} catch (writeError) {
			console.error(
				"[process-video] Failed to save processing error",
				writeError,
			);
		} finally {
			if (prefetchToken)
				await cleanupPrefetchFiles(videoId, rawFileKey, prefetchToken, false);
		}
		throw new FatalError(errorMessage);
	}
}

async function validateProcessingRequest(
	videoId: string,
	rawFileKey: string,
): Promise<void> {
	"use step";

	const mediaServerUrl = serverEnv().MEDIA_SERVER_URL;
	if (!mediaServerUrl) {
		throw new FatalError("MEDIA_SERVER_URL is not configured");
	}

	const [video] = await db()
		.select()
		.from(videos)
		.where(eq(videos.id, videoId as Video.VideoId));

	if (!video) {
		throw new FatalError("Video does not exist");
	}

	const [upload] = await db()
		.select()
		.from(videoUploads)
		.where(eq(videoUploads.videoId, videoId as Video.VideoId));

	if (!upload) {
		throw new FatalError("Upload does not exist");
	}

	if (upload.rawFileKey !== rawFileKey) {
		throw new FatalError("Upload raw file key does not match");
	}

	if (upload.phase !== "processing") {
		throw new FatalError("Upload is not ready for processing");
	}
}

const MEDIA_SERVER_START_MAX_ATTEMPTS = 2;
const MEDIA_SERVER_START_RETRY_BASE_MS = 250;
const MEDIA_SERVER_PRESIGNED_GET_EXPIRES_SECONDS = 3 * 60 * 60;
const MEDIA_SERVER_PRESIGNED_PUT_EXPIRES_SECONDS = 3 * 60 * 60;

function getInputExtension(rawFileKey: string): string {
	const parts = rawFileKey.split(".");
	const extension = parts.at(-1)?.toLowerCase();

	if (!extension) {
		return ".mp4";
	}

	return `.${extension}`;
}

async function waitForRetry(delayMs: number): Promise<void> {
	await new Promise((resolve) => setTimeout(resolve, delayMs));
}

async function startMediaServerProcessJob(
	mediaServerUrl: string,
	body: {
		videoId: string;
		userId: string;
		videoUrl: string;
		outputPresignedUrl: string;
		thumbnailPresignedUrl: string;
		previewGifPresignedUrl: string;
		webhookUrl: string;
		webhookSecret?: string;
		inputExtension: string;
		audioLevels?: boolean;
		importedOriginal?: boolean;
		maxOutputSeconds?: number;
		prefetch?: { manifestUrl: string; outputUrl: string };
		progressiveArm?: ProgressiveArm;
	},
): Promise<string> {
	for (let attempt = 0; attempt < MEDIA_SERVER_START_MAX_ATTEMPTS; attempt++) {
		const headers: Record<string, string> = {
			"Content-Type": "application/json",
		};
		if (body.webhookSecret) {
			headers["x-media-server-secret"] = body.webhookSecret;
		}

		const response = await fetch(`${mediaServerUrl}/video/process`, {
			method: "POST",
			headers,
			body: JSON.stringify(body),
		});

		if (response.ok) {
			const { jobId } = (await response.json()) as { jobId: string };
			return jobId;
		}

		const errorData = (await response.json().catch(() => ({}))) as {
			error?: string;
			code?: string;
			details?: string;
			instanceId?: string;
			pid?: number;
			activeVideoProcesses?: number;
			maxConcurrentVideoProcesses?: number;
			jobCount?: number;
		};
		const baseErrorMessage =
			errorData.error ||
			errorData.details ||
			"Video processing failed to start";
		const busyDiagnostics =
			errorData.code === "SERVER_BUSY"
				? [
						errorData.instanceId ? `instance=${errorData.instanceId}` : null,
						typeof errorData.pid === "number" ? `pid=${errorData.pid}` : null,
						typeof errorData.activeVideoProcesses === "number" &&
						typeof errorData.maxConcurrentVideoProcesses === "number"
							? `active=${errorData.activeVideoProcesses}/${errorData.maxConcurrentVideoProcesses}`
							: null,
						typeof errorData.jobCount === "number"
							? `jobCount=${errorData.jobCount}`
							: null,
					]
						.filter(Boolean)
						.join(", ")
				: "";
		const errorMessage = busyDiagnostics
			? `${baseErrorMessage} (${busyDiagnostics})`
			: baseErrorMessage;
		const shouldRetry =
			response.status === 503 &&
			(errorData.code === "SERVER_BUSY" ||
				errorMessage.includes("Server is busy"));

		if (shouldRetry && attempt < MEDIA_SERVER_START_MAX_ATTEMPTS - 1) {
			await waitForRetry(MEDIA_SERVER_START_RETRY_BASE_MS * 2 ** attempt);
			continue;
		}

		if (shouldRetry) {
			throw createMediaServerCapacityError({
				response,
				message: errorMessage,
				videoId: body.videoId,
			});
		}

		throw new Error(errorMessage);
	}

	throw new Error("Video processing failed to start");
}

async function processVideoOnMediaServer(
	videoId: string,
	userId: string,
	rawFileKey: string,
	_bucketId: string | null,
	prefetchToken?: string,
): Promise<void> {
	"use step";

	const mediaServerUrl = serverEnv().MEDIA_SERVER_URL;
	const webhookBaseUrl =
		serverEnv().MEDIA_SERVER_WEBHOOK_URL || serverEnv().WEB_URL;
	if (!mediaServerUrl) {
		throw new FatalError("MEDIA_SERVER_URL is not configured");
	}

	const [video] = await db()
		.select()
		.from(videos)
		.where(eq(videos.id, Video.VideoId.make(videoId)));

	if (!video) {
		throw new FatalError("Video does not exist");
	}

	const rejection = await getMediaProcessingRejection({
		ownerId: video.ownerId,
		rawFileKey,
	});
	if (rejection) {
		throw new FatalError(rejection);
	}

	const freePlanLimitSeconds = await getFreePlanDurationLimit(video);

	const videoDomain = decodeStorageVideo(video);

	const [bucket] =
		await Storage.getAccessForVideo(videoDomain).pipe(runWorkflowPromise);

	const arm = progressiveArmForSource(videoDomain, bucket.provider, rawFileKey);
	const prefetchKeys = prefetchToken
		? progressivePrefetchKeys(userId, videoId, prefetchToken)
		: null;
	const prefetch =
		arm === "prefetch" && prefetchKeys
			? {
					manifestUrl: await bucket
						.getInternalSignedObjectUrl(prefetchKeys.manifest, {
							expiresIn: MEDIA_SERVER_PRESIGNED_GET_EXPIRES_SECONDS,
						})
						.pipe(runWorkflowPromise),
					outputUrl: await bucket
						.getInternalSignedObjectUrl(prefetchKeys.output, {
							expiresIn: MEDIA_SERVER_PRESIGNED_GET_EXPIRES_SECONDS,
						})
						.pipe(runWorkflowPromise),
				}
			: undefined;

	const rawVideoUrl = await bucket
		.getInternalSignedObjectUrl(rawFileKey, {
			expiresIn: MEDIA_SERVER_PRESIGNED_GET_EXPIRES_SECONDS,
		})
		.pipe(runWorkflowPromise);

	const outputKey = `${userId}/${videoId}/result.mp4`;
	const thumbnailKey = `${userId}/${videoId}/screenshot/screen-capture.jpg`;
	const previewGifKey = `${userId}/${videoId}/preview/animated-preview.gif`;

	const outputPresignedUrl = await bucket
		.getInternalPresignedPutUrl(
			outputKey,
			{
				ContentType: "video/mp4",
			},
			{ expiresIn: MEDIA_SERVER_PRESIGNED_PUT_EXPIRES_SECONDS },
		)
		.pipe(runWorkflowPromise);

	const thumbnailPresignedUrl = await bucket
		.getInternalPresignedPutUrl(
			thumbnailKey,
			{
				ContentType: "image/jpeg",
			},
			{ expiresIn: MEDIA_SERVER_PRESIGNED_PUT_EXPIRES_SECONDS },
		)
		.pipe(runWorkflowPromise);

	const previewGifPresignedUrl = await bucket
		.getInternalPresignedPutUrl(
			previewGifKey,
			{
				ContentType: "image/gif",
				CacheControl: "public, max-age=31536000, immutable",
			},
			{ expiresIn: MEDIA_SERVER_PRESIGNED_PUT_EXPIRES_SECONDS },
		)
		.pipe(runWorkflowPromise);

	const [limitedUpload] =
		freePlanLimitSeconds === null
			? []
			: await db()
					.select({ startedAt: videoUploads.startedAt })
					.from(videoUploads)
					.where(eq(videoUploads.videoId, videoId as Video.VideoId));
	const webhookUrl = `${webhookBaseUrl}/api/webhooks/media-server/progress?retryable=true${
		freePlanLimitSeconds === null
			? ""
			: `&${FREE_PLAN_DURATION_WEBHOOK_PARAM}=${limitedUpload?.startedAt.getTime() ?? 0}`
	}`;
	const webhookSecret = serverEnv().MEDIA_SERVER_WEBHOOK_SECRET;

	await db()
		.update(videoUploads)
		.set({
			phase: "processing",
			processingProgress: 0,
			processingMessage: "Starting video processing...",
			processingError: null,
			updatedAt: new Date(),
		})
		.where(eq(videoUploads.videoId, videoId as Video.VideoId));

	await startMediaServerProcessJob(mediaServerUrl, {
		audioLevels: video.source.type === "webMP4",
		videoId,
		userId,
		videoUrl: rawVideoUrl,
		outputPresignedUrl,
		thumbnailPresignedUrl,
		previewGifPresignedUrl,
		webhookUrl,
		webhookSecret: webhookSecret || undefined,
		inputExtension: getInputExtension(rawFileKey),
		importedOriginal:
			video.metadata?.loomDeferredProcessing?.rawFileKey === rawFileKey ||
			undefined,
		...(freePlanLimitSeconds === null
			? {}
			: { maxOutputSeconds: freePlanLimitSeconds }),
		...(prefetch ? { prefetch } : {}),
		...(arm ? { progressiveArm: arm } : {}),
	});
}

function progressiveArmForSource(
	video: Pick<Video.Video, "id" | "bucketId" | "storageIntegrationId">,
	provider: string,
	rawFileKey: string,
): ProgressiveArm | null {
	const fileName = rawFileKey.split("/").pop() ?? "";
	return provider === "s3" &&
		fileName.startsWith("raw-upload.") &&
		Option.isNone(video.bucketId) &&
		Option.isNone(video.storageIntegrationId)
		? progressiveArm(video.id)
		: null;
}

async function saveMetadataAndComplete(
	videoId: string,
	metadata: { duration: number; width: number; height: number; fps: number },
): Promise<void> {
	"use step";

	const duration = getValidDuration(metadata.duration);

	await db()
		.update(videos)
		.set({
			width: metadata.width,
			height: metadata.height,
			fps: metadata.fps,
			...(duration === undefined ? {} : { duration }),
		})
		.where(eq(videos.id, videoId as Video.VideoId));

	await db()
		.delete(videoUploads)
		.where(eq(videoUploads.videoId, videoId as Video.VideoId));
}

async function cleanupRawUpload(
	videoId: string,
	rawFileKey: string,
): Promise<void> {
	"use step";

	try {
		const [video] = await db()
			.select()
			.from(videos)
			.where(eq(videos.id, Video.VideoId.make(videoId)));

		if (!video) return;

		const videoDomain = decodeStorageVideo(video);

		const [bucket] =
			await Storage.getAccessForVideo(videoDomain).pipe(runWorkflowPromise);

		await bucket.deleteObject(rawFileKey).pipe(runWorkflowPromise);
	} catch (error) {
		console.error("[process-video] Failed to delete raw upload", error);
	}
}

async function prefetchStorage(
	videoId: string,
	rawFileKey: string,
	prefetchToken: string,
) {
	if (!/^[a-f0-9]{24}$/.test(prefetchToken)) return null;
	const [video] = await db()
		.select()
		.from(videos)
		.where(eq(videos.id, Video.VideoId.make(videoId)));
	if (!video) return null;
	const videoDomain = decodeStorageVideo(video);
	const [bucket] =
		await Storage.getAccessForVideo(videoDomain).pipe(runWorkflowPromise);
	if (
		progressiveArmForSource(videoDomain, bucket.provider, rawFileKey) !==
		"prefetch"
	)
		return null;
	return {
		bucket,
		keys: progressivePrefetchKeys(video.ownerId, video.id, prefetchToken),
	};
}

async function prefetchSettled(
	videoId: string,
	rawFileKey: string,
	prefetchToken: string,
): Promise<boolean> {
	"use step";

	try {
		const storage = await prefetchStorage(videoId, rawFileKey, prefetchToken);
		if (!storage) return true;
		const manifest = await storage.bucket
			.getObject(storage.keys.manifest)
			.pipe(runWorkflowPromise);
		return isPrefetchSettled(Option.getOrNull(manifest));
	} catch (error) {
		console.error("[process-video] Failed to read prefetch manifest", error);
		return false;
	}
}

async function prefetchFinished(
	videoId: string,
	rawFileKey: string,
	prefetchToken: string,
): Promise<boolean> {
	"use step";

	try {
		const storage = await prefetchStorage(videoId, rawFileKey, prefetchToken);
		if (!storage) return true;
		const manifest = await storage.bucket
			.getObject(storage.keys.manifest)
			.pipe(Effect.timeout(PREFETCH_STORAGE_TIMEOUT), runWorkflowPromise);
		return isPrefetchFinal(Option.getOrNull(manifest));
	} catch (error) {
		console.error("[process-video] Failed to read prefetch manifest", error);
		return false;
	}
}

async function cancelPrefetch(
	videoId: string,
	rawFileKey: string,
	prefetchToken: string,
): Promise<void> {
	"use step";

	const storage = await prefetchStorage(videoId, rawFileKey, prefetchToken);
	if (!storage) return;
	await storage.bucket
		.putObject(storage.keys.cancel, "cancelled", { contentType: "text/plain" })
		.pipe(Effect.timeout(PREFETCH_STORAGE_TIMEOUT), runWorkflowPromise);
}

// Returns whether the cancel marker can be deleted. It must outlive a prefetch
// that was requested but has not started, or that prefetch would run.
async function stopPrefetch(
	videoId: string,
	rawFileKey: string,
	prefetchToken: string,
): Promise<boolean> {
	if (await prefetchFinished(videoId, rawFileKey, prefetchToken)) return false;
	try {
		await cancelPrefetch(videoId, rawFileKey, prefetchToken);
	} catch (error) {
		console.error("[process-video] Failed to cancel prefetch", error);
	}
	for (let check = 0; check < PREFETCH_STOP_CHECKS; check++) {
		await sleep("5s");
		if (await prefetchFinished(videoId, rawFileKey, prefetchToken)) return true;
	}
	return false;
}

async function cleanupPrefetchFiles(
	videoId: string,
	rawFileKey: string,
	prefetchToken: string,
	waitForPrefetch: boolean,
): Promise<void> {
	try {
		let deleteCancel = false;
		if (waitForPrefetch) {
			for (let check = 0; check < PREFETCH_SETTLE_CHECKS; check++) {
				if (await prefetchSettled(videoId, rawFileKey, prefetchToken)) break;
				await sleep("30s");
			}
		} else {
			deleteCancel = await stopPrefetch(videoId, rawFileKey, prefetchToken);
		}
		await deletePrefetchFiles(videoId, rawFileKey, prefetchToken, deleteCancel);
	} catch (error) {
		console.error("[process-video] Prefetch cleanup failed", error);
	}
}

async function deletePrefetchFiles(
	videoId: string,
	rawFileKey: string,
	prefetchToken: string,
	deleteCancel: boolean,
): Promise<void> {
	"use step";

	try {
		const storage = await prefetchStorage(videoId, rawFileKey, prefetchToken);
		if (!storage) return;
		const { output, manifest, cancel } = storage.keys;
		for (const key of [output, manifest, ...(deleteCancel ? [cancel] : [])]) {
			await storage.bucket.deleteObject(key).pipe(runWorkflowPromise);
		}
	} catch (error) {
		console.error("[process-video] Failed to delete prefetch files", error);
	}
}

async function queueProcessedVideoTranscription(
	videoId: string,
): Promise<void> {
	"use step";

	if (!serverEnv().ASSEMBLY_API_KEY) return;
	try {
		const [owner] = await db()
			.select({
				id: videos.ownerId,
				stripeSubscriptionStatus: users.stripeSubscriptionStatus,
				thirdPartyStripeSubscriptionId: users.thirdPartyStripeSubscriptionId,
			})
			.from(videos)
			.innerJoin(users, eq(videos.ownerId, users.id))
			.where(eq(videos.id, Video.VideoId.make(videoId)));

		if (!owner) return;

		const result = await transcribeVideo(
			Video.VideoId.make(videoId),
			owner.id,
			isAiGenerationEnabledForUser(owner),
		);

		if (!result.success) {
			console.warn("[process-video] Failed to queue transcription", {
				videoId,
				message: result.message,
			});
		}
	} catch (error) {
		console.warn("[process-video] Failed to queue transcription", {
			videoId,
			error,
		});
	}
}

async function setProcessingError(
	videoId: string,
	errorMessage: string,
): Promise<void> {
	"use step";

	await db()
		.update(videoUploads)
		.set({
			phase: "error",
			processingProgress: 0,
			processingMessage: isFreePlanDurationError(errorMessage)
				? freePlanDurationExceededMessage
				: "Video processing failed",
			processingError: errorMessage,
			updatedAt: new Date(),
		})
		.where(eq(videoUploads.videoId, videoId as Video.VideoId));
}

async function markVideoWaitingForCapacity(videoId: string): Promise<void> {
	"use step";

	await db()
		.update(videoUploads)
		.set({
			processingMessage: "Queued for video processing...",
			processingError: null,
			updatedAt: new Date(),
		})
		.where(eq(videoUploads.videoId, videoId as Video.VideoId));
}
