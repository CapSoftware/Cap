import { createHash, timingSafeEqual } from "node:crypto";
import { db } from "@cap/database";
import { videos, videoUploads } from "@cap/database/schema";
import type { VideoMetadata } from "@cap/database/types";
import { serverEnv } from "@cap/env";
import type { Video } from "@cap/web-domain";
import { and, eq, isNull, ne, or, sql } from "drizzle-orm";
import { type NextRequest, NextResponse } from "next/server";
import { handleAudioLevelPublication } from "@/lib/audio-level-publication";
import { SourceCommitPendingError } from "@/lib/desktop-recording-jobs";
import { applyDesktopRecordingProgress } from "@/lib/desktop-recording-publication";
import { createVerifiedRecordingReceipt } from "@/lib/desktop-recording-upload-status";
import {
	type RecordingVerification,
	recordingVerificationSchema,
} from "@/lib/desktop-recording-verification";
import { queueDesktopSegmentsFinalization } from "@/lib/desktop-segments-finalization";
import { applyDeveloperVideoProgress } from "@/lib/developer-video-processing";
import {
	exceedsFreePlanMeasuredDuration,
	FREE_PLAN_DURATION_WEBHOOK_PARAM,
	MEDIA_LENGTH_LIMIT_ERROR_PREFIX,
	measuredMediaSeconds,
} from "@/lib/free-plan-duration";
import { rejectFreePlanOverLimitVideo } from "@/lib/free-plan-duration-rejection";
import { recordFreePlanMeasure } from "@/lib/free-plan-measure";
import { invalidateGoogleDriveStorageQuotaCache } from "@/lib/google-drive-storage-quota";
import { signalLoomImportFinished } from "@/lib/loom-import-signal";
import { getLoomImportSignalToken } from "@/lib/loom-import-signal-token";
import { endLoomMediaAttempt } from "@/lib/loom-media-dispatch";
import { MEDIA_SERVER_SHUTDOWN_MESSAGE } from "@/lib/media-client";
import { recordMediaInputPolicyStrike } from "@/lib/media-input-policy-strikes";
import {
	MEDIA_INPUT_POLICY_ERROR_CODE,
	MEDIA_INPUT_REJECTED_ERROR_PREFIX,
} from "@/lib/media-processing-policy";
import {
	queueVideoTranscription,
	shouldQueueTranscriptionAfterMediaComplete,
} from "@/lib/queue-video-transcription";
import { isEditSourceKey } from "@/lib/video-edit-processing";
import { applyEditProgress } from "@/lib/video-edit-progress";

interface ProgressWebhookPayload {
	manifestSha256?: string;
	recordingVerification?: {
		request: RecordingVerification;
		fullDecode: boolean;
		objectIdentity?: string;
	};
	jobId: string;
	videoId: string;
	phase:
		| "queued"
		| "downloading"
		| "probing"
		| "processing"
		| "uploading"
		| "generating_thumbnail"
		| "complete"
		| "error"
		| "cancelled";
	progress: number;
	message?: string;
	error?: string;
	errorCode?: string;
	metadata?: {
		duration: number;
		width: number;
		height: number;
		fps: number;
		videoCodec: string;
		audioCodec: string | null;
		audioChannels: number | null;
		sampleRate: number | null;
		bitrate: number;
		fileSize: number;
		timestampSpan?: number | null;
	};
	deferredSourceKey?: string;
}

function getValidDuration(duration: number) {
	return Number.isFinite(duration) && duration > 0 ? duration : undefined;
}

function mapPhaseToDbPhase(
	phase: ProgressWebhookPayload["phase"],
): "uploading" | "processing" | "generating_thumbnail" | "complete" | "error" {
	switch (phase) {
		case "queued":
		case "downloading":
		case "probing":
		case "processing":
		case "uploading":
			return "processing";
		case "generating_thumbnail":
			return "generating_thumbnail";
		case "complete":
			return "complete";
		case "error":
		case "cancelled":
			return "error";
		default:
			return "processing";
	}
}

function isCurrentLoomProgress(
	metadata: VideoMetadata | null | undefined,
	signalToken: string,
	payload: ProgressWebhookPayload,
) {
	const run = metadata?.loomImportRun;
	const dispatch = run?.mediaDispatch;
	// A failure can be reported again until it is acknowledged.
	const isFailure = payload.phase === "error" || payload.phase === "cancelled";
	return Boolean(
		run &&
			run.dispatch !== "rejected" &&
			dispatch &&
			dispatch.state !== "rejected" &&
			dispatch.videoId === payload.videoId &&
			dispatch.attemptId.startsWith(`${run.runId}:`) &&
			signalToken ===
				getLoomImportSignalToken(payload.videoId, dispatch.attemptId) &&
			(isFailure || dispatch.endedAttemptId !== dispatch.attemptId) &&
			(!dispatch.jobId || dispatch.jobId === payload.jobId),
	);
}

export async function POST(request: NextRequest) {
	try {
		const webhookSecret = serverEnv().MEDIA_SERVER_WEBHOOK_SECRET;
		const authHeader = request.headers.get("x-media-server-secret");
		// Hash both sides to a fixed-length digest before the constant-time
		// compare. This avoids comparing raw inputs whose UTF-8 byte length can
		// differ from their UTF-16 `.length` (which would throw a RangeError) and
		// removes the length pre-check that would otherwise leak the secret size.
		const digest = (value: string) =>
			createHash("sha256").update(value, "utf8").digest();
		if (
			!webhookSecret ||
			!authHeader ||
			!timingSafeEqual(digest(authHeader), digest(webhookSecret))
		) {
			return NextResponse.json({ error: "Unauthorized" }, { status: 401 });
		}

		const body: unknown = await request.json();
		if (
			body &&
			typeof body === "object" &&
			"kind" in body &&
			body.kind === "audio-levels"
		)
			return NextResponse.json(await handleAudioLevelPublication(body));
		const developerVideoPart =
			request.nextUrl.searchParams.get("developerVideo");
		if (developerVideoPart && body && typeof body === "object")
			return NextResponse.json(
				await applyDeveloperVideoProgress(
					body,
					developerVideoPart,
					request.nextUrl.searchParams.get("token"),
				),
			);
		const payload = body as ProgressWebhookPayload;
		const signalToken = request.nextUrl.searchParams.get("signal");
		if (signalToken !== null) {
			const [video] = await db()
				.select({ metadata: videos.metadata })
				.from(videos)
				.where(eq(videos.id, payload.videoId as Video.VideoId));
			if (!isCurrentLoomProgress(video?.metadata, signalToken, payload)) {
				return NextResponse.json({ success: true });
			}
		}
		const commitProgress = async (
			write: (
				database: Pick<ReturnType<typeof db>, "update" | "delete">,
			) => Promise<void>,
		) => {
			if (signalToken === null) {
				await write(db());
				return true;
			}
			return db().transaction(async (tx) => {
				const [video] = await tx
					.select({ metadata: videos.metadata })
					.from(videos)
					.where(eq(videos.id, payload.videoId as Video.VideoId))
					.for("update");
				if (!isCurrentLoomProgress(video?.metadata, signalToken, payload))
					return false;
				const dispatch = video?.metadata?.loomImportRun?.mediaDispatch;
				// A repeated failure only wakes the import again.
				if (dispatch && dispatch.endedAttemptId === dispatch.attemptId)
					return true;
				await write(tx);
				return true;
			});
		};
		const isInputPolicyViolation =
			payload.phase === "error" &&
			payload.errorCode === MEDIA_INPUT_POLICY_ERROR_CODE;
		const recordPolicyStrike = async () => {
			if (isInputPolicyViolation && typeof payload.videoId === "string") {
				try {
					await recordMediaInputPolicyStrike({
						videoId: payload.videoId as Video.VideoId,
					});
				} catch (error) {
					console.error(
						"[media-server-webhook] Failed to record input policy",
						{
							videoId: payload.videoId,
							error,
						},
					);
				}
			}
		};
		if (signalToken === null) await recordPolicyStrike();
		if (
			await applyEditProgress(
				payload,
				request.nextUrl.searchParams.get("editOperation"),
				request.nextUrl.searchParams.get("editStartedAt"),
			)
		) {
			return NextResponse.json({ success: true });
		}
		const recordingProgress = await applyDesktopRecordingProgress(payload);
		if (recordingProgress.handled) {
			if (recordingProgress.published) {
				try {
					await queueVideoTranscription(payload.videoId as Video.VideoId);
				} catch {
					console.warn(
						"[media-server-webhook] Transcription queue unavailable",
						{
							videoId: payload.videoId,
						},
					);
				}
			}
			return NextResponse.json(
				{
					success: recordingProgress.status === 200,
					...(recordingProgress.recordingWorker
						? { recordingWorker: recordingProgress.recordingWorker }
						: {}),
				},
				{ status: recordingProgress.status ?? 200 },
			);
		}
		const isRetryableWorkflowError =
			request.nextUrl.searchParams.get("retryable") === "true" &&
			(payload.phase === "error" ||
				(payload.phase === "cancelled" &&
					payload.message === MEDIA_SERVER_SHUTDOWN_MESSAGE));

		console.log(
			"[media-server-webhook] Received progress update for video %s: %s (%d%%)",
			payload.videoId,
			payload.phase,
			payload.progress,
		);

		const dbPhase = mapPhaseToDbPhase(payload.phase);
		// The limit applies only to the upload this job was started for: a
		// late callback from an earlier upload is handled like any other.
		const limitedUpload = request.nextUrl.searchParams.get(
			FREE_PLAN_DURATION_WEBHOOK_PARAM,
		);
		const freePlanLimited = limitedUpload !== null;
		const isLimitedUpload = (upload: { startedAt: Date | null } | undefined) =>
			freePlanLimited &&
			upload?.startedAt?.getTime().toString() === limitedUpload;

		if (
			freePlanLimited &&
			payload.phase === "error" &&
			payload.error?.startsWith(`${MEDIA_LENGTH_LIMIT_ERROR_PREFIX}:`)
		) {
			const [currentVideo] = await db()
				.select()
				.from(videos)
				.where(eq(videos.id, payload.videoId as Video.VideoId));
			const [currentUpload] = await db()
				.select({
					rawFileKey: videoUploads.rawFileKey,
					startedAt: videoUploads.startedAt,
				})
				.from(videoUploads)
				.where(eq(videoUploads.videoId, payload.videoId as Video.VideoId));
			const status =
				!currentVideo || !currentUpload
					? "no-upload"
					: isLimitedUpload(currentUpload)
						? await rejectFreePlanOverLimitVideo(currentVideo, currentUpload)
						: "not-limited";
			if (status !== "not-limited")
				return NextResponse.json({ success: true, status });
		}

		if (dbPhase === "complete") {
			const [currentVideo] = await db()
				.select()
				.from(videos)
				.where(eq(videos.id, payload.videoId as Video.VideoId));
			const [currentUpload] = await db()
				.select({
					rawFileKey: videoUploads.rawFileKey,
					startedAt: videoUploads.startedAt,
				})
				.from(videoUploads)
				.where(eq(videoUploads.videoId, payload.videoId as Video.VideoId));
			const isEditUpload =
				currentVideo &&
				isEditSourceKey({
					ownerId: currentVideo.ownerId,
					videoId: payload.videoId,
					rawFileKey: currentUpload?.rawFileKey,
				});
			const proof = payload.recordingVerification;
			if (
				!isEditUpload &&
				!recordingProgress.allowLegacyProcessing &&
				(currentVideo?.source.type === "desktopSegments" ||
					currentVideo?.source.type === "desktopMP4")
			) {
				try {
					await queueDesktopSegmentsFinalization({
						videoId: currentVideo.id,
						userId: currentVideo.ownerId,
						verification: proof
							? recordingVerificationSchema.parse(proof.request)
							: undefined,
					});
				} catch (error) {
					if (!(error instanceof SourceCommitPendingError)) throw error;
				}
				return NextResponse.json({
					success: true,
					status: "queued-for-verification",
				});
			}
			if (
				currentVideo &&
				!isEditUpload &&
				isLimitedUpload(currentUpload) &&
				exceedsFreePlanMeasuredDuration(
					measuredMediaSeconds(payload.metadata),
				) &&
				(await rejectFreePlanOverLimitVideo(
					currentVideo,
					currentUpload,
					measuredMediaSeconds(payload.metadata),
				)) === "rejected"
			) {
				return NextResponse.json({ success: true, status: "rejected" });
			}
			const processedSeconds = measuredMediaSeconds(payload.metadata);
			if (
				currentVideo &&
				currentUpload &&
				!isEditUpload &&
				freePlanLimited &&
				processedSeconds !== null
			)
				await recordFreePlanMeasure(
					currentVideo.id,
					`${currentVideo.ownerId}/${currentVideo.id}/result.mp4`,
					processedSeconds,
				).catch((error) =>
					console.error(
						"[media-server-webhook] Could not record the length of %s:",
						currentVideo.id,
						error,
					),
				);
			const receipt = proof
				? currentVideo && payload.metadata
					? await createVerifiedRecordingReceipt(
							currentVideo,
							recordingVerificationSchema.parse(proof.request),
							payload.metadata,
							proof.fullDecode,
							proof.objectIdentity,
						)
					: null
				: undefined;
			if (receipt === null) {
				return NextResponse.json(
					{
						error: "Recording completion is missing required verification data",
					},
					{ status: 503 },
				);
			}

			const transcribeOnView =
				request.nextUrl.searchParams.get("transcription") === "on-view";
			const previewOnView =
				request.nextUrl.searchParams.get("preview") === "on-view";
			const deferredSourceKey =
				currentVideo &&
				typeof payload.deferredSourceKey === "string" &&
				payload.deferredSourceKey.startsWith(
					`${currentVideo.ownerId}/${currentVideo.id}/`,
				) &&
				payload.deferredSourceKey.endsWith(".webm")
					? payload.deferredSourceKey
					: undefined;
			const metadataUpdates = [
				...(transcribeOnView
					? [sql`'$.transcribeOnView', JSON_EXTRACT('true', '$')`]
					: []),
				...(previewOnView && !payload.deferredSourceKey
					? [
							sql`'$.loomPreviewGif', COALESCE(JSON_EXTRACT(${videos.metadata}, '$.loomPreviewGif'), JSON_OBJECT('status', 'pending'))`,
						]
					: []),
				...(currentVideo?.metadata?.loomDeferredProcessing &&
				currentUpload?.rawFileKey ===
					currentVideo.metadata.loomDeferredProcessing.rawFileKey
					? [sql`'$.loomDeferredProcessing.status', 'complete'`]
					: []),
				...(deferredSourceKey
					? [
							sql`'$.loomDeferredProcessing', IF(JSON_EXTRACT(${videos.metadata}, '$.loomDeferredProcessing') IS NULL, JSON_OBJECT('rawFileKey', ${deferredSourceKey}, 'status', 'pending'), JSON_EXTRACT(${videos.metadata}, '$.loomDeferredProcessing'))`,
						]
					: []),
			];
			const saved = await commitProgress(async (database) => {
				if (payload.metadata) {
					const duration = getValidDuration(payload.metadata.duration);
					await database
						.update(videos)
						.set({
							width: payload.metadata.width,
							height: payload.metadata.height,
							fps: payload.metadata.fps,
							...(duration === undefined ? {} : { duration }),
						})
						.where(eq(videos.id, payload.videoId as Video.VideoId));
				}
				if (currentVideo && metadataUpdates.length > 0) {
					await database
						.update(videos)
						.set({
							metadata: sql`JSON_SET(COALESCE(${videos.metadata}, JSON_OBJECT()), ${sql.join(metadataUpdates, sql`, `)})`,
						})
						.where(eq(videos.id, currentVideo.id));
				}

				if (receipt) {
					await database
						.update(videos)
						.set({
							source: { type: "desktopMP4" as const },
							...(receipt
								? {
										metadata: sql`JSON_SET(COALESCE(${videos.metadata}, JSON_OBJECT()), '$.desktopRecordingUpload', JSON_OBJECT('version', ${receipt.version}, 'artifact', JSON_EXTRACT(${JSON.stringify(receipt.artifact)}, '$'), 'fileSize', ${receipt.fileSize}, 'duration', ${receipt.duration}, 'hasAudio', JSON_EXTRACT(${JSON.stringify(receipt.hasAudio)}, '$'), 'fullDecode', JSON_EXTRACT('true', '$'), 'requiredAudioVerified', JSON_EXTRACT(${JSON.stringify(receipt.requiredAudioVerified)}, '$'), 'objectIdentity', ${receipt.objectIdentity}))`,
									}
								: {}),
						})
						.where(eq(videos.id, payload.videoId as Video.VideoId));
				}

				if (isEditUpload) {
					await database
						.update(videoUploads)
						.set({
							phase: "complete",
							processingProgress: 100,
							processingMessage: payload.message,
							processingError: null,
							updatedAt: new Date(),
						})
						.where(eq(videoUploads.videoId, payload.videoId as Video.VideoId));
				} else {
					await database
						.delete(videoUploads)
						.where(
							and(
								eq(videoUploads.videoId, payload.videoId as Video.VideoId),
								deferredSourceKey
									? or(
											isNull(videoUploads.rawFileKey),
											ne(videoUploads.rawFileKey, deferredSourceKey),
										)
									: undefined,
							),
						);
				}
			});
			if (!saved) return NextResponse.json({ success: true });
			await invalidateGoogleDriveStorageQuotaCache(
				currentVideo?.storageIntegrationId,
			);

			if (
				!transcribeOnView &&
				shouldQueueTranscriptionAfterMediaComplete(
					currentVideo?.source.type,
					Boolean(isEditUpload),
				)
			) {
				try {
					const result = await queueVideoTranscription(
						payload.videoId as Video.VideoId,
					);
					if (!result.success) {
						console.warn(
							"[media-server-webhook] Failed to queue transcription",
							{ videoId: payload.videoId, message: result.message },
						);
					}
				} catch (error) {
					console.warn("[media-server-webhook] Failed to queue transcription", {
						videoId: payload.videoId,
						error,
					});
				}
			}
		} else if (dbPhase === "error") {
			const detail = payload.error || payload.message || "Unknown error";
			const processingError = isInputPolicyViolation
				? `${MEDIA_INPUT_REJECTED_ERROR_PREFIX}: ${detail}`
				: detail;
			const saved = await commitProgress(async (database) => {
				if (signalToken !== null)
					await endLoomMediaAttempt(
						database,
						payload.videoId,
						signalToken.slice(
							getLoomImportSignalToken(payload.videoId, "").length,
						),
					);
				if (isRetryableWorkflowError && !isInputPolicyViolation) {
					await database
						.update(videoUploads)
						.set({
							phase: "processing",
							processingProgress: Math.round(payload.progress),
							processingError,
							processingMessage: "Retrying video processing...",
							updatedAt: new Date(),
						})
						.where(eq(videoUploads.videoId, payload.videoId as Video.VideoId));
				} else {
					await database
						.update(videoUploads)
						.set({
							phase: "error",
							processingError,
							processingMessage: payload.message,
							updatedAt: new Date(),
						})
						.where(eq(videoUploads.videoId, payload.videoId as Video.VideoId));
				}
			});
			if (!saved) return NextResponse.json({ success: true });
		} else {
			const saved = await commitProgress(async (database) => {
				await database
					.update(videoUploads)
					.set({
						phase: dbPhase,
						processingProgress: Math.round(payload.progress),
						processingMessage: payload.message,
						processingError: null,
						updatedAt: new Date(),
					})
					.where(eq(videoUploads.videoId, payload.videoId as Video.VideoId));
			});
			if (!saved) return NextResponse.json({ success: true });
		}

		if (signalToken !== null) await recordPolicyStrike();
		if (dbPhase === "complete" || dbPhase === "error")
			await signalLoomImportFinished(
				signalToken,
				payload.videoId,
				payload.phase,
			);

		return NextResponse.json({ success: true });
	} catch (error) {
		console.error("[media-server-webhook] Error processing webhook:", error);
		return NextResponse.json(
			{ error: "Internal server error" },
			{ status: 500 },
		);
	}
}
