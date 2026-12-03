import { db } from "@cap/database";
import { users, videos, videoUploads } from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { Storage } from "@cap/web-backend/src/Storage/index";
import { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Option } from "effect";
import { FatalError, sleep } from "workflow";
import { isAiGenerationEnabledForUser } from "@/lib/ai-generation-entitlement";
import {
	FREE_PLAN_DURATION_WEBHOOK_PARAM,
	freePlanDurationExceededMessage,
	getFreePlanDurationLimit,
	isFreePlanDurationError,
} from "@/lib/free-plan-duration";
import {
	readMediaServerVideoJob,
	startMediaServerVideoJob,
} from "@/lib/media-client";
import { getMediaProcessingRejection } from "@/lib/media-processing-policy";
import {
	createMediaServerCapacityError,
	isMediaServerCapacityError,
} from "@/lib/media-server-backpressure";
import {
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

// A job can stop waiting for a prefetch that is still finishing, so its files
// are deleted only once it has written its last one.
const PREFETCH_SETTLE_CHECKS = 20;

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
		await generateShareHlsLadder(videoId, userId);

		if (prefetchToken) {
			for (let check = 0; check < PREFETCH_SETTLE_CHECKS; check++) {
				if (await prefetchSettled(videoId, rawFileKey, prefetchToken)) break;
				await sleep("30s");
			}
			await deletePrefetchFiles(videoId, rawFileKey, prefetchToken);
		}

		return {
			success: true,
			message: "Video processing completed",
			metadata,
		};
	} catch (error) {
		const errorMessage = error instanceof Error ? error.message : String(error);
		await setProcessingError(videoId, errorMessage);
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
const IMMUTABLE_MEDIA_CACHE_CONTROL = "public, max-age=31536000, immutable";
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
		cacheControl?: string;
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
				CacheControl: IMMUTABLE_MEDIA_CACHE_CONTROL,
			},
			{ expiresIn: MEDIA_SERVER_PRESIGNED_PUT_EXPIRES_SECONDS },
		)
		.pipe(runWorkflowPromise);

	const thumbnailPresignedUrl = await bucket
		.getInternalPresignedPutUrl(
			thumbnailKey,
			{
				ContentType: "image/jpeg",
				CacheControl: IMMUTABLE_MEDIA_CACHE_CONTROL,
			},
			{ expiresIn: MEDIA_SERVER_PRESIGNED_PUT_EXPIRES_SECONDS },
		)
		.pipe(runWorkflowPromise);

	const previewGifPresignedUrl = await bucket
		.getInternalPresignedPutUrl(
			previewGifKey,
			{
				ContentType: "image/gif",
				CacheControl: IMMUTABLE_MEDIA_CACHE_CONTROL,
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
		cacheControl: IMMUTABLE_MEDIA_CACHE_CONTROL,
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

const SHARE_HLS_POLL_INTERVAL_MS = 15_000;
const SHARE_HLS_TIMEOUT_MS = 3 * 60 * 60 * 1_000;
const SHARE_HLS_START_ATTEMPTS = 3;
const SHARE_HLS_UNREACHABLE_LIMIT = 40;
const SHARE_HLS_VIDEO_TIERS = ["2160p", "1440p", "1080p", "720p", "360p"];
const SHARE_HLS_PLAYLIST_CONTENT_TYPE = "application/vnd.apple.mpegurl";
const SHARE_HLS_MEDIA_CONTENT_TYPE = "video/mp4";

export function shareHlsMasterKeyForOutputKey(outputKey: string): string {
	const base = outputKey.endsWith(".mp4") ? outputKey.slice(0, -4) : outputKey;
	return `${base}.hls/master.m3u8`;
}

function shareHlsObjectKey(outputKey: string, name: string): string {
	const base = outputKey.endsWith(".mp4") ? outputKey.slice(0, -4) : outputKey;
	return `${base}.hls/${name}`;
}

function progressiveOutputKey(video: typeof videos.$inferSelect) {
	if (video.source.type !== "desktopMP4" && video.source.type !== "webMP4")
		return undefined;
	return (
		Video.getRetainedRecordingOutputKey(
			video.ownerId,
			video.id,
			video.source.outputKey,
		) ?? `${video.ownerId}/${video.id}/result.mp4`
	);
}

export async function generateShareHlsLadder(
	videoId: string,
	userId: string,
): Promise<void> {
	try {
		let started: Awaited<ReturnType<typeof startShareHlsLadder>> = null;
		for (let attempt = 0; attempt < SHARE_HLS_START_ATTEMPTS; attempt++) {
			started = await startShareHlsLadder(videoId, userId);
			if (started?.status === "started" || started?.status !== "retry") break;
			await sleep(SHARE_HLS_POLL_INTERVAL_MS);
		}
		if (started?.status !== "started") return;

		const deadline = Date.now() + SHARE_HLS_TIMEOUT_MS;
		let unreachable = 0;
		while (Date.now() < deadline) {
			await sleep(SHARE_HLS_POLL_INTERVAL_MS);
			const status = await readShareHlsLadderJob(
				videoId,
				started.jobId,
				started.outputKey,
			);
			if (status === "complete") return;
			if (status === "failed") return;
			if (status === "unreachable") {
				unreachable++;
				if (unreachable >= SHARE_HLS_UNREACHABLE_LIMIT) return;
			} else {
				unreachable = 0;
			}
		}
	} catch (error) {
		console.warn("[process-video] Share HLS ladder generation failed", {
			videoId,
			error,
		});
	}
}

type ShareHlsLadderStart =
	| { status: "started"; jobId: string; outputKey: string }
	| { status: "retry" }
	| { status: "skipped" }
	| null;

async function startShareHlsLadder(
	videoId: string,
	userId: string,
): Promise<ShareHlsLadderStart> {
	"use step";

	const [video] = await db()
		.select()
		.from(videos)
		.where(eq(videos.id, Video.VideoId.make(videoId)));
	if (!video || video.ownerId !== userId) return null;
	const outputKey = progressiveOutputKey(video);
	if (!outputKey) return { status: "skipped" };
	const masterKey = shareHlsMasterKeyForOutputKey(outputKey);
	const existingHlsMasterKey =
		"hlsMasterKey" in video.source ? video.source.hlsMasterKey : undefined;
	if (existingHlsMasterKey === masterKey) return { status: "skipped" };
	if (
		!video.width ||
		!video.height ||
		video.width <= 0 ||
		video.height <= 0 ||
		!video.duration ||
		video.duration <= 0
	)
		return { status: "skipped" };

	const [bucket] = await Storage.getAccessForVideo(
		decodeStorageVideo(video),
	).pipe(runWorkflowPromise);
	const videoUrl = await bucket
		.getInternalSignedObjectUrl(outputKey, {
			expiresIn: MEDIA_SERVER_PRESIGNED_GET_EXPIRES_SECONDS,
		})
		.pipe(runWorkflowPromise);

	const names = [
		["master.m3u8", SHARE_HLS_PLAYLIST_CONTENT_TYPE],
		["audio.m3u8", SHARE_HLS_PLAYLIST_CONTENT_TYPE],
		["audio.m4s", SHARE_HLS_MEDIA_CONTENT_TYPE],
		...SHARE_HLS_VIDEO_TIERS.flatMap(
			(tier) =>
				[
					[`${tier}.m3u8`, SHARE_HLS_PLAYLIST_CONTENT_TYPE],
					[`${tier}.m4s`, SHARE_HLS_MEDIA_CONTENT_TYPE],
				] as const,
		),
	] as const;
	const uploadEntries = await Promise.all(
		names.map(async ([name, contentType]) => {
			const url = await bucket
				.getInternalPresignedPutUrl(
					shareHlsObjectKey(outputKey, name),
					{
						ContentType: contentType,
						CacheControl: IMMUTABLE_MEDIA_CACHE_CONTROL,
					},
					{ expiresIn: MEDIA_SERVER_PRESIGNED_PUT_EXPIRES_SECONDS },
				)
				.pipe(runWorkflowPromise);
			return [name, url] as const;
		}),
	);
	const start = await startMediaServerVideoJob("/video/ladder", {
		videoId,
		userId,
		videoUrl,
		inputExtension: ".mp4",
		maxTier: "1080p",
		includeAudio: true,
		uploads: Object.fromEntries(uploadEntries),
		cacheControl: IMMUTABLE_MEDIA_CACHE_CONTROL,
	});
	if (start.status === "started")
		return { status: "started", jobId: start.jobId, outputKey };
	if (
		start.status === "busy" ||
		start.status === "unreachable" ||
		start.status === "unconfirmed"
	)
		return { status: "retry" };
	return { status: "skipped" };
}

async function readShareHlsLadderJob(
	videoId: string,
	jobId: string,
	outputKey: string,
): Promise<"running" | "complete" | "failed" | "unreachable"> {
	"use step";

	const status = await readMediaServerVideoJob(jobId, videoId);
	if (status.status === "running") return "running";
	if (status.status === "unreachable") return "unreachable";
	if (status.status !== "finished" || status.progress.phase !== "complete")
		return "failed";
	return (await persistShareHlsLadder(videoId, outputKey))
		? "complete"
		: "failed";
}

async function persistShareHlsLadder(
	videoId: string,
	outputKey: string,
): Promise<boolean> {
	const masterKey = shareHlsMasterKeyForOutputKey(outputKey);
	return await db().transaction(async (tx) => {
		const [video] = await tx
			.select()
			.from(videos)
			.where(eq(videos.id, Video.VideoId.make(videoId)))
			.for("update");
		if (!video || progressiveOutputKey(video) !== outputKey) return false;
		if (video.source.type !== "desktopMP4" && video.source.type !== "webMP4")
			return false;
		const source = {
			...video.source,
			hlsMasterKey: masterKey,
		};
		await tx
			.update(videos)
			.set({ source })
			.where(eq(videos.id, Video.VideoId.make(videoId)));
		return true;
	});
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
		keys: progressivePrefetchKeys(video.ownerId, videoId, prefetchToken),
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
		return true;
	}
}

async function deletePrefetchFiles(
	videoId: string,
	rawFileKey: string,
	prefetchToken: string,
): Promise<void> {
	"use step";

	try {
		const storage = await prefetchStorage(videoId, rawFileKey, prefetchToken);
		if (!storage) return;
		await Promise.all(
			[storage.keys.manifest, storage.keys.output].map((key) =>
				storage.bucket.deleteObject(key).pipe(runWorkflowPromise),
			),
		);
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
