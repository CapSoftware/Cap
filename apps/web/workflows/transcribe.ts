import { randomUUID } from "node:crypto";
import { promises as fs } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { db } from "@cap/database";
import {
	organizations,
	users,
	videoEdits,
	videos,
	videoUploads,
} from "@cap/database/schema";
import type { VideoEditSpec, VideoMetadata } from "@cap/database/types";
import { serverEnv } from "@cap/env";
import { Storage } from "@cap/web-backend/src/Storage/index";
import {
	type AiGenerationLanguage,
	parseAiGenerationLanguage,
	type User,
	Video,
} from "@cap/web-domain";
import { and, count, eq, gte, isNull, lt, or, sql } from "drizzle-orm";
import { Either, Option, Schema } from "effect";
import { FatalError, sleep } from "workflow";
import { start } from "workflow/api";
import { isAiGenerationEnabledForUser } from "@/lib/ai-generation-entitlement";
import {
	createAssemblyAIClient,
	getAssemblyAITranscriptionOptions,
} from "@/lib/assemblyai";
import {
	ENHANCED_AUDIO_CONTENT_TYPE,
	ENHANCED_AUDIO_EXTENSION,
	enhanceAudioFromUrl,
} from "@/lib/audio-enhance";
import { checkHasAudioTrack, extractAudioFromUrl } from "@/lib/audio-extract";
import {
	createEditTranscript,
	editTranscriptWordsToCaptionVtt,
	getEditTranscriptBackfillStatus,
	getEditTranscriptObjectKey,
	serializeEditTranscript,
} from "@/lib/edit-transcript";
import { encryptEditTranscriptObject } from "@/lib/edit-transcript-storage";
import { startAiGeneration } from "@/lib/generate-ai";
import {
	IMPORT_TRANSCRIPTION_LIMIT,
	IMPORT_TRANSCRIPTION_MAX_WAIT_MS,
	IMPORT_TRANSCRIPTION_SETTLE_SECONDS,
	importTranscriptionWaitSeconds,
} from "@/lib/import-transcription-queue";
import { getLiveTranscriptObjectKey } from "@/lib/live-transcribe-core";
import {
	checkHasAudioTrackViaMediaServer,
	extractAudioViaMediaServer,
	isMediaServerConfigured,
	probeVideoViaMediaServer,
} from "@/lib/media-client";
import { isMediaProcessingSuspended } from "@/lib/media-processing-policy";
import { planSegmentsAudioExtraction } from "@/lib/segments-audio";
import { downloadConcatenatedSegments } from "@/lib/segments-audio-download";
import { fetchStorageUrl } from "@/lib/storage-fetch";
import { decodeStorageVideo } from "@/lib/video-storage";
import { runWorkflowPromise } from "@/lib/workflow-runtime";

interface TranscribeWorkflowPayload {
	videoId: string;
	userId: string;
	aiGenerationEnabled: boolean;
	/**
	 * The recording's segments are fully uploaded but the mux into result.mp4
	 * has not finished; transcribe directly from the segment audio and defer
	 * back to the normal post-mux queue if that isn't possible.
	 */
	earlyFromSegments?: boolean;
	/**
	 * Imports are transcribed on their first view, and a whole library can be
	 * opened at once, so each one waits behind its workspace's earlier ones.
	 */
	queuedAt?: string;
}

interface VideoData {
	tempAudioFilename: string;
	video: typeof videos.$inferSelect;
	transcriptionDisabled: boolean;
	aiGenerationLanguage: AiGenerationLanguage;
}

interface BackfillEditTranscriptPayload {
	videoId: string;
	userId: string;
	requestId: string;
}

const EDIT_TRANSCRIPT_TEMP_AUDIO_FILENAME = "audio-edit-transcript-v3-temp.mp3";

interface TranscriptionArtifacts {
	vtt: string;
	editTranscript: string;
}

export async function transcribeVideoWorkflow(
	payload: TranscribeWorkflowPayload,
) {
	"use workflow";

	const { videoId, queuedAt } = payload;
	let { userId, aiGenerationEnabled } = payload;

	let videoData: VideoData | undefined;
	try {
		if (queuedAt && !(await waitForImportTurn(videoId, queuedAt))) {
			return { success: true, message: "Transcription is no longer queued" };
		}
		videoData = await validateVideo(videoId);
		if (
			videoData.video.transcriptionStatus !== "PROCESSING" ||
			(!queuedAt && videoData.video.ownerId !== userId)
		)
			return { success: true, message: "Transcription superseded" };
		if (queuedAt) {
			// The video can change hands, or its owner be suspended, during the wait.
			userId = videoData.video.ownerId;
			const owner = await readOwnerAccess(userId);
			if (owner.suspended) {
				await finishTranscription(videoData.video, null);
				return {
					success: false,
					message: "Transcription is unavailable for this account",
				};
			}
			aiGenerationEnabled &&= owner.aiGenerationEnabled;
		}
	} catch (error) {
		if (videoData) await finishTranscription(videoData.video, "ERROR");
		else await markError(videoId);
		throw error;
	}

	if (videoData.transcriptionDisabled) {
		await finishTranscription(videoData.video, "SKIPPED");
		return { success: true, message: "Transcription disabled - skipped" };
	}

	try {
		let audioUrl: string | null;
		let videoDurationMs = Math.max(0, (videoData.video.duration ?? 0) * 1000);

		if (payload.earlyFromSegments && canUseSegments(videoData.video)) {
			const segments = await extractAudioFromSegmentsStep(
				videoId,
				userId,
				videoData.video,
				videoData.tempAudioFilename,
			);

			if (segments.status === "no-audio") {
				await finishTranscription(videoData.video, "NO_AUDIO");
				return {
					success: true,
					message: "Video has no audio track - skipped transcription",
				};
			}

			if (segments.status !== "ok" || !segments.audioUrl) {
				// The early path must never end worse than today's timing: clean up
				// while we still hold the claim, release it, then explicitly re-offer
				// the video to the normal path — the post-mux queue may have already
				// run and been rejected by our claim, so we cannot rely on it firing
				// again.
				await cleanupTempAudio(
					videoId,
					userId,
					videoData.video,
					videoData.tempAudioFilename,
				);
				if (await finishTranscription(videoData.video, null)) {
					await requeueAfterEarlyDefer(videoId, userId, aiGenerationEnabled);
				}
				return {
					success: true,
					message: `Early transcription deferred: ${
						segments.status === "unavailable" ? segments.reason : "no audio URL"
					}`,
				};
			}

			audioUrl = segments.audioUrl;
			if (videoDurationMs <= 0 && (segments.durationMs ?? 0) > 0) {
				videoDurationMs = segments.durationMs ?? 0;
			}
		} else {
			audioUrl = await extractAudio(
				videoId,
				userId,
				videoData.video,
				videoData.tempAudioFilename,
			);
		}

		if (!audioUrl) {
			await finishTranscription(videoData.video, "NO_AUDIO");
			return {
				success: true,
				message: "Video has no audio track - skipped transcription",
			};
		}

		const transcription = await transcribeWithAssemblyAI(
			audioUrl,
			videoData.aiGenerationLanguage,
			videoDurationMs,
		);

		const saved = await saveTranscription(
			videoId,
			userId,
			videoData.video,
			transcription,
		);
		if (saved === false) {
			await cleanupTempAudio(
				videoId,
				userId,
				videoData.video,
				videoData.tempAudioFilename,
			);
			return { success: true, message: "Transcription superseded" };
		}
	} catch (error) {
		if (
			typeof error === "object" &&
			error !== null &&
			"message" in error &&
			typeof error.message === "string" &&
			error.message.toLowerCase().includes("no spoken audio")
		) {
			await finishTranscription(videoData.video, "NO_AUDIO");
			await cleanupTempAudio(
				videoId,
				userId,
				videoData.video,
				videoData.tempAudioFilename,
			);
			return {
				success: true,
				message: "Video has no spoken audio - skipped transcription",
			};
		}

		await finishTranscription(videoData.video, "ERROR");
		await cleanupTempAudio(
			videoId,
			userId,
			videoData.video,
			videoData.tempAudioFilename,
		);
		throw error;
	}

	await cleanupTempAudio(
		videoId,
		userId,
		videoData.video,
		videoData.tempAudioFilename,
	);

	if (aiGenerationEnabled) {
		await queueAiGeneration(videoId, userId);
	}

	return { success: true, message: "Transcription completed successfully" };
}

export async function backfillEditTranscriptWorkflow(
	payload: BackfillEditTranscriptPayload,
) {
	"use workflow";

	const { videoId, userId, requestId } = payload;
	let video: typeof videos.$inferSelect;

	try {
		video = await validateEditTranscriptBackfill(videoId, userId, requestId);
		// Legacy videos only: the transcript must describe the ORIGINAL media, so
		// edited videos are transcribed from their preserved source mp4.
		const videoEdit = await loadVideoEditForBackfill(videoId);
		const audioUrl = await extractAudio(
			videoId,
			userId,
			video,
			EDIT_TRANSCRIPT_TEMP_AUDIO_FILENAME,
			videoEdit?.sourceKey,
		);
		if (!audioUrl) {
			await saveEditTranscriptBackfillError(videoId, requestId, video);
			return { success: false };
		}

		const editTranscript = await transcribeEditTranscriptWithAssemblyAI(
			audioUrl,
			videoEdit ? videoEdit.editSpec.sourceDuration : (video.duration ?? 0),
		);
		await saveEditTranscriptBackfill(
			videoId,
			userId,
			requestId,
			video,
			editTranscript,
		);
		await cleanupTempAudio(
			videoId,
			userId,
			video,
			EDIT_TRANSCRIPT_TEMP_AUDIO_FILENAME,
		);
		return { success: true };
	} catch (error) {
		console.error(
			`[transcribe] Editable transcript backfill failed for ${videoId}`,
			error,
		);
		const loadedVideo = await loadVideoForEditTranscriptBackfill(videoId);
		if (loadedVideo?.ownerId === userId) {
			await saveEditTranscriptBackfillError(videoId, requestId, loadedVideo);
			await cleanupTempAudio(
				videoId,
				userId,
				loadedVideo,
				EDIT_TRANSCRIPT_TEMP_AUDIO_FILENAME,
			);
		}
		return { success: false };
	}
}

async function waitForImportTurn(
	videoId: string,
	queuedAt: string,
): Promise<boolean> {
	let waitSeconds = IMPORT_TRANSCRIPTION_SETTLE_SECONDS;
	let waitedMs = 0;

	while (waitedMs < IMPORT_TRANSCRIPTION_MAX_WAIT_MS) {
		await sleep(`${waitSeconds}s`);
		waitedMs += waitSeconds * 1000;
		// A failed check only means asking again: an error here would fail the
		// import for good.
		const place = await readImportPlace(videoId, queuedAt).catch(() => null);
		if (place && !place.queued) return false;
		if (place && place.ahead < IMPORT_TRANSCRIPTION_LIMIT) return true;
		waitSeconds = importTranscriptionWaitSeconds(place?.ahead ?? null);
	}
	return true;
}

async function readImportPlace(
	videoId: string,
	queuedAt: string,
): Promise<{ queued: boolean; ahead: number }> {
	"use step";

	const [video] = await db()
		.select({
			orgId: videos.orgId,
			metadata: videos.metadata,
			transcriptionStatus: videos.transcriptionStatus,
		})
		.from(videos)
		.where(eq(videos.id, videoId as Video.VideoId));
	// A retry can queue the video again while this run is still asleep.
	const latestQueuedAt = video?.metadata?.transcriptionQueuedAt ?? queuedAt;
	if (
		video?.transcriptionStatus !== "PROCESSING" ||
		latestQueuedAt !== queuedAt
	) {
		return { queued: false, ahead: 0 };
	}

	const otherQueuedAt = sql<string>`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.transcriptionQueuedAt'))`;
	const [row] = await db()
		.select({ ahead: count() })
		.from(videos)
		.where(
			and(
				eq(videos.isScreenshot, false),
				eq(videos.transcriptionStatus, "PROCESSING"),
				eq(videos.orgId, video.orgId),
				gte(
					otherQueuedAt,
					new Date(Date.now() - IMPORT_TRANSCRIPTION_MAX_WAIT_MS).toISOString(),
				),
				or(
					lt(otherQueuedAt, queuedAt),
					and(
						eq(otherQueuedAt, queuedAt),
						lt(videos.id, videoId as Video.VideoId),
					),
				),
			),
		);
	return { queued: true, ahead: row?.ahead ?? 0 };
}

async function readOwnerAccess(
	userId: string,
): Promise<{ suspended: boolean; aiGenerationEnabled: boolean }> {
	"use step";

	const ownerId = userId as User.UserId;
	const [suspended, [owner]] = await Promise.all([
		isMediaProcessingSuspended(ownerId),
		db()
			.select({
				stripeSubscriptionStatus: users.stripeSubscriptionStatus,
				thirdPartyStripeSubscriptionId: users.thirdPartyStripeSubscriptionId,
			})
			.from(users)
			.where(eq(users.id, ownerId)),
	]);
	return {
		suspended,
		aiGenerationEnabled: isAiGenerationEnabledForUser(owner),
	};
}

async function validateVideo(videoId: string): Promise<VideoData> {
	"use step";

	if (!serverEnv().ASSEMBLY_API_KEY) {
		throw new FatalError("Missing ASSEMBLY_API_KEY");
	}

	const query = await db()
		.select({
			video: videos,
			settings: videos.settings,
			orgSettings: organizations.settings,
		})
		.from(videos)
		.leftJoin(organizations, eq(videos.orgId, organizations.id))
		.where(eq(videos.id, videoId as Video.VideoId));

	if (query.length === 0) {
		throw new FatalError("Video does not exist");
	}

	const result = query[0];
	if (!result?.video) {
		throw new FatalError("Video information is missing");
	}

	const transcriptionDisabled =
		result.video.settings?.disableTranscript ??
		result.orgSettings?.disableTranscript ??
		false;

	return {
		video: result.video,
		tempAudioFilename: `audio-temp-${randomUUID()}.mp3`,
		transcriptionDisabled,
		aiGenerationLanguage: parseAiGenerationLanguage(
			result.orgSettings?.aiGenerationLanguage,
		),
	};
}

async function loadVideoForEditTranscriptBackfill(videoId: string) {
	"use step";

	const [video] = await db()
		.select()
		.from(videos)
		.where(eq(videos.id, videoId as Video.VideoId));
	return video ?? null;
}

async function loadVideoEditForBackfill(
	videoId: string,
): Promise<{ sourceKey: string; editSpec: VideoEditSpec } | null> {
	"use step";

	const [edit] = await db()
		.select({
			sourceKey: videoEdits.sourceKey,
			editSpec: videoEdits.editSpec,
		})
		.from(videoEdits)
		.where(eq(videoEdits.videoId, videoId as Video.VideoId));

	return edit ?? null;
}

async function validateEditTranscriptBackfill(
	videoId: string,
	userId: string,
	requestId: string,
) {
	"use step";

	if (!serverEnv().ASSEMBLY_API_KEY) {
		throw new FatalError("Missing ASSEMBLY_API_KEY");
	}

	const [video] = await db()
		.select()
		.from(videos)
		.where(eq(videos.id, videoId as Video.VideoId));
	if (!video || video.ownerId !== userId) {
		throw new FatalError("Video does not exist");
	}
	if (
		video.transcriptionStatus !== "COMPLETE" ||
		video.isScreenshot ||
		(video.source.type !== "desktopMP4" && video.source.type !== "webMP4") ||
		!video.duration ||
		video.duration <= 0
	) {
		throw new FatalError("Transcript editing is not available");
	}
	const status = getEditTranscriptBackfillStatus(video.metadata);
	if (status?.status !== "processing" || status.requestId !== requestId) {
		throw new FatalError("Transcript request expired");
	}

	return video;
}

/**
 * Every terminal transcription outcome must clear the live-transcription
 * metadata flag, or share pages keep polling for a live transcript that can
 * never resolve. Guarded so videos without the flag see a 0-row update.
 */
async function clearLiveTranscriptFlag(videoId: string): Promise<void> {
	try {
		await db()
			.update(videos)
			.set({
				metadata: sql`JSON_REMOVE(COALESCE(${videos.metadata}, JSON_OBJECT()), '$.liveTranscript')`,
				updatedAt: sql`${videos.updatedAt}`,
			})
			.where(
				and(
					eq(videos.id, videoId as Video.VideoId),
					sql`JSON_EXTRACT(COALESCE(${videos.metadata}, JSON_OBJECT()), '$.liveTranscript') IS NOT NULL`,
				),
			);
	} catch (error) {
		console.warn(
			`[transcribe] Failed to clear live transcript flag for ${videoId}`,
			error,
		);
	}
}

function canUseSegments(video: typeof videos.$inferSelect) {
	if (video.source.type === "desktopSegments") return true;
	if (video.source.type !== "desktopMP4") return false;
	// The legacy mux also writes a receipt. An admin replacement uses the
	// same canonical path, but removes the receipt.
	const receipt = video.metadata?.desktopRecordingUpload;
	return (
		receipt?.artifact.kind === "segments" &&
		receipt.outputKey === video.source.outputKey
	);
}

function matchesTranscriptionSource(
	current: typeof videos.$inferSelect,
	video: typeof videos.$inferSelect,
) {
	if (
		current.ownerId !== video.ownerId ||
		current.bucket !== video.bucket ||
		current.storageIntegrationId !== video.storageIntegrationId ||
		current.metadata?.adminReplacementId !==
			video.metadata?.adminReplacementId ||
		current.metadata?.editProcessing?.resultCommitted
	)
		return false;
	if (video.source.type === "desktopSegments") return canUseSegments(current);
	const key =
		"outputKey" in current.source ? current.source.outputKey : undefined;
	return (
		current.source.type === video.source.type &&
		key === ("outputKey" in video.source ? video.source.outputKey : undefined)
	);
}

async function finishTranscription(
	video: typeof videos.$inferSelect,
	status: "NO_AUDIO" | "ERROR" | "SKIPPED" | null,
) {
	"use step";
	return db().transaction(async (tx) => {
		const [current] = await tx
			.select()
			.from(videos)
			.where(eq(videos.id, video.id))
			.for("update");
		if (!current || !matchesTranscriptionSource(current, video)) return false;
		// A worker can lose the step result after committing the release.
		if (current.transcriptionStatus !== "PROCESSING")
			return status === null && current.transcriptionStatus === null;
		await tx
			.update(videos)
			.set({
				transcriptionStatus: status,
				...(status && current.metadata?.liveTranscript
					? {
							metadata: sql`JSON_REMOVE(${videos.metadata}, '$.liveTranscript')`,
						}
					: {}),
			})
			.where(eq(videos.id, video.id));
		return true;
	});
}

async function markError(videoId: string): Promise<void> {
	"use step";

	await db()
		.update(videos)
		.set({ transcriptionStatus: "ERROR" })
		.where(
			and(
				eq(videos.id, videoId as Video.VideoId),
				eq(videos.transcriptionStatus, "PROCESSING"),
			),
		);
	await clearLiveTranscriptFlag(videoId);
}

/**
 * After an early-path deferral, put the video back on the normal
 * transcription path. Mirrors lib/transcribe.ts semantics without importing
 * it (that would be a module cycle): no-op while the mux still owns the
 * upload row — its completion queues transcription — otherwise claim and
 * start a normal (non-early) workflow right away.
 */
async function requeueAfterEarlyDefer(
	videoId: string,
	userId: string,
	aiGenerationEnabled: boolean,
): Promise<void> {
	"use step";

	const upload = await db()
		.select({ phase: videoUploads.phase })
		.from(videoUploads)
		.where(eq(videoUploads.videoId, videoId as Video.VideoId))
		.limit(1);

	if (
		upload[0]?.phase === "uploading" ||
		upload[0]?.phase === "processing" ||
		upload[0]?.phase === "generating_thumbnail"
	) {
		return;
	}

	const claim = await db()
		.update(videos)
		.set({ transcriptionStatus: "PROCESSING" })
		.where(
			and(
				eq(videos.id, videoId as Video.VideoId),
				isNull(videos.transcriptionStatus),
			),
		);
	const affectedRows = Array.isArray(claim)
		? ((claim[0] as { affectedRows?: number } | undefined)?.affectedRows ?? 0)
		: ((claim as { affectedRows?: number } | undefined)?.affectedRows ?? 0);
	if (affectedRows === 0) return;

	try {
		await start(transcribeVideoWorkflow, [
			{ videoId, userId, aiGenerationEnabled },
		]);
	} catch (error) {
		await db()
			.update(videos)
			.set({ transcriptionStatus: null })
			.where(eq(videos.id, videoId as Video.VideoId));
		throw error;
	}
}

async function extractAudio(
	videoId: string,
	userId: string,
	video: typeof videos.$inferSelect,
	tempAudioFilename = "audio-temp.mp3",
	sourceKeyOverride?: string,
): Promise<string | null> {
	"use step";

	const [bucket] = await Storage.getAccessForVideo(
		decodeStorageVideo(video),
	).pipe(runWorkflowPromise);

	let videoUrl: string;
	try {
		videoUrl = await resolveVideoSourceUrl(
			videoId,
			userId,
			video,
			sourceKeyOverride,
		);
	} catch (error) {
		// Instant-mode recordings can be transcribed straight from their uploaded
		// audio segments when no muxed source exists (self-hosted deployments
		// without a media server never produce a result.mp4 at all).
		if (!sourceKeyOverride && canUseSegments(video)) {
			const segments = await extractAudioFromSegmentsImpl(
				videoId,
				userId,
				video,
				tempAudioFilename,
			);
			if (segments.status === "ok") return segments.audioUrl;
			if (segments.status === "no-audio") return null;
			console.warn(
				`[transcribe] Segments audio fallback unavailable for ${videoId}: ${segments.reason}`,
			);
		}
		throw error;
	}

	const useMediaServer = isMediaServerConfigured();
	console.log(
		`[transcribe] Audio detection: useMediaServer=${useMediaServer}, videoId=${videoId}`,
	);

	let hasAudio: boolean;
	let audioBuffer: Buffer;

	if (useMediaServer) {
		try {
			const probe = await probeVideoViaMediaServer(videoUrl);
			console.log(
				`[transcribe] Probe result for ${videoId}: audioCodec=${probe.audioCodec}, videoCodec=${probe.videoCodec}, duration=${probe.duration}, audioChannels=${probe.audioChannels}, sampleRate=${probe.sampleRate}`,
			);
			hasAudio = probe.audioCodec !== null;
		} catch (probeError) {
			console.error(
				`[transcribe] Probe failed for ${videoId}, falling back to audio check:`,
				probeError,
			);
			hasAudio = await checkHasAudioTrackViaMediaServer(videoUrl);
			console.log(
				`[transcribe] Fallback audio check result for ${videoId}: hasAudio=${hasAudio}`,
			);
		}

		if (!hasAudio) {
			console.log(
				`[transcribe] No audio track detected for ${videoId} via media server`,
			);
			return null;
		}

		audioBuffer = await extractAudioViaMediaServer(videoUrl);
	} else {
		hasAudio = await checkHasAudioTrack(videoUrl);
		console.log(
			`[transcribe] Local ffmpeg audio check for ${videoId}: hasAudio=${hasAudio}`,
		);
		if (!hasAudio) {
			return null;
		}

		const result = await extractAudioFromUrl(videoUrl);

		try {
			audioBuffer = await fs.readFile(result.filePath);
		} finally {
			await result.cleanup();
		}
	}

	console.log(
		`[transcribe] Extracted audio for ${videoId}: ${audioBuffer.length} bytes`,
	);

	const audioKey = `${userId}/${videoId}/${tempAudioFilename}`;

	await bucket
		.putObject(audioKey, audioBuffer, {
			contentType: "audio/mpeg",
		})
		.pipe(runWorkflowPromise);

	const audioSignedUrl = await bucket
		.getInternalSignedObjectUrl(audioKey)
		.pipe(runWorkflowPromise);

	return audioSignedUrl;
}

async function resolveVideoSourceUrl(
	videoId: string,
	userId: string,
	video: typeof videos.$inferSelect,
	sourceKeyOverride?: string,
): Promise<string> {
	const [resolvedBucket] = await Storage.getAccessForVideo(
		decodeStorageVideo(video),
	).pipe(runWorkflowPromise);

	const upload = await db()
		.select({ rawFileKey: videoUploads.rawFileKey })
		.from(videoUploads)
		.where(eq(videoUploads.videoId, videoId as Video.VideoId))
		.limit(1);

	const candidateKeys = (
		sourceKeyOverride
			? [sourceKeyOverride]
			: [`${userId}/${videoId}/result.mp4`, upload[0]?.rawFileKey]
	).filter(
		(value, index, values): value is string =>
			Boolean(value) && values.indexOf(value) === index,
	);

	for (const key of candidateKeys) {
		const url = await resolvedBucket
			.getInternalSignedObjectUrl(key)
			.pipe(runWorkflowPromise);
		const response = await fetchStorageUrl(url, {
			method: "GET",
			headers: { range: "bytes=0-0" },
		});

		if (response.ok) {
			console.log(`[transcribe] Using video source ${key}`);
			return url;
		}
	}

	throw new Error("Video file not accessible");
}

type SegmentsAudioExtraction =
	| { status: "ok"; audioUrl: string; durationMs: number }
	| { status: "no-audio" }
	| { status: "unavailable"; reason: string };

async function extractAudioFromSegmentsStep(
	videoId: string,
	userId: string,
	video: typeof videos.$inferSelect,
	tempAudioFilename: string,
): Promise<SegmentsAudioExtraction> {
	"use step";

	return extractAudioFromSegmentsImpl(
		videoId,
		userId,
		video,
		tempAudioFilename,
	);
}

/**
 * Build the transcription audio input straight from the recording's uploaded
 * fMP4 audio segments (init.mp4 + segment_*.m4s byte-concatenate into a valid
 * fragmented MP4). Never throws: any failure reports "unavailable" so callers
 * can fall back to the muxed result.mp4 path instead of erroring the video.
 */
async function extractAudioFromSegmentsImpl(
	videoId: string,
	userId: string,
	video: typeof videos.$inferSelect,
	tempAudioFilename = "audio-temp.mp3",
): Promise<SegmentsAudioExtraction> {
	try {
		const [bucket] = await Storage.getAccessForVideo(
			decodeStorageVideo(video),
		).pipe(runWorkflowPromise);

		const segSource = new Video.SegmentsSource({
			videoId,
			ownerId: video.ownerId,
		});

		const manifestContent = await bucket
			.getObject(segSource.getManifestKey())
			.pipe(runWorkflowPromise);
		const manifestJson = Option.getOrNull(manifestContent);
		if (!manifestJson) {
			return { status: "unavailable", reason: "segment manifest not found" };
		}

		let parsed: unknown;
		try {
			parsed = JSON.parse(manifestJson);
		} catch {
			return { status: "unavailable", reason: "invalid segment manifest JSON" };
		}

		const decoded = Schema.decodeUnknownEither(Video.SegmentManifest)(parsed);
		if (Either.isLeft(decoded)) {
			return {
				status: "unavailable",
				reason: "invalid segment manifest format",
			};
		}
		const manifest = decoded.right;

		const plan = planSegmentsAudioExtraction(manifest);
		if (plan.status !== "ok") return plan;

		const segmentUrls = await Promise.all([
			bucket
				.getInternalSignedObjectUrl(segSource.getAudioInitKey())
				.pipe(runWorkflowPromise),
			...plan.entries.map((entry) =>
				bucket
					.getInternalSignedObjectUrl(segSource.getAudioSegmentKey(entry.index))
					.pipe(runWorkflowPromise),
			),
		]);

		const concatPath = join(tmpdir(), `segments-audio-${randomUUID()}.mp4`);
		try {
			const totalBytes = await downloadConcatenatedSegments(
				segmentUrls,
				concatPath,
			);
			console.log(
				`[transcribe] Assembled ${plan.entries.length} audio segments (${totalBytes} bytes) for ${videoId}`,
			);

			// The concatenated init + fragments form a valid fragmented MP4 that
			// AssemblyAI ingests directly — no transcode, and no ffmpeg binary
			// (which is not available in the serverless runtime). The temp object
			// keeps the same key regardless of container so cleanupTempAudio's
			// contract is untouched.
			const audioBuffer = await fs.readFile(concatPath);

			const audioKey = `${userId}/${videoId}/${tempAudioFilename}`;
			await bucket
				.putObject(audioKey, audioBuffer, {
					contentType: "audio/mp4",
				})
				.pipe(runWorkflowPromise);

			const audioSignedUrl = await bucket
				.getInternalSignedObjectUrl(audioKey)
				.pipe(runWorkflowPromise);

			return {
				status: "ok",
				audioUrl: audioSignedUrl,
				durationMs: plan.totalDurationMs,
			};
		} finally {
			await fs.unlink(concatPath).catch(() => {});
		}
	} catch (error) {
		return {
			status: "unavailable",
			reason: error instanceof Error ? error.message : String(error),
		};
	}
}

async function transcribeWithAssemblyAI(
	audioUrl: string,
	language: AiGenerationLanguage,
	videoDurationMs: number,
): Promise<TranscriptionArtifacts> {
	"use step";

	const audioResponse = await fetchStorageUrl(audioUrl);
	if (!audioResponse.ok) {
		throw new Error(
			`Audio URL not accessible: ${audioResponse.status} ${audioResponse.statusText}`,
		);
	}

	const audioBuffer = Buffer.from(await audioResponse.arrayBuffer());
	const client = createAssemblyAIClient();

	const transcript = await client.transcripts.transcribe({
		audio: audioBuffer,
		...getAssemblyAITranscriptionOptions(language),
		disfluencies: true,
	});

	console.log(
		`[transcribe] AssemblyAI transcript ${transcript.id} finished with status=${transcript.status}, model=${transcript.speech_model_used ?? "unknown"}`,
	);

	if (transcript.status === "error") {
		const transcriptError = transcript.error ?? "Unknown error";
		const message = `AssemblyAI transcription failed (id=${transcript.id}, language=${language}): ${transcriptError}`;

		if (transcriptError.toLowerCase().includes("no spoken audio")) {
			throw new FatalError(message);
		}

		throw new Error(message);
	}

	// One paid pass produces both artifacts: the immutable word transcript (in
	// the original media timeline) and the caption VTT derived from those words.
	const durationMs =
		videoDurationMs > 0
			? videoDurationMs
			: (transcript.audio_duration ?? 0) * 1000;
	const editTranscript = createEditTranscript(transcript, durationMs);

	return {
		vtt: editTranscriptWordsToCaptionVtt(editTranscript.words),
		editTranscript: serializeEditTranscript(editTranscript),
	};
}

async function transcribeEditTranscriptWithAssemblyAI(
	audioUrl: string,
	videoDurationSeconds: number,
): Promise<string> {
	"use step";

	const audioResponse = await fetchStorageUrl(audioUrl);
	if (!audioResponse.ok) {
		throw new Error(
			`Audio URL not accessible: ${audioResponse.status} ${audioResponse.statusText}`,
		);
	}

	const audioBuffer = Buffer.from(await audioResponse.arrayBuffer());
	const client = createAssemblyAIClient();
	const transcript = await client.transcripts.transcribe({
		audio: audioBuffer,
		...getAssemblyAITranscriptionOptions("auto"),
		disfluencies: true,
	});

	console.log(
		`[transcribe] AssemblyAI editable transcript ${transcript.id} finished with status=${transcript.status}, model=${transcript.speech_model_used ?? "unknown"}`,
	);

	if (transcript.status === "error") {
		throw new Error(
			`AssemblyAI editable transcription failed (id=${transcript.id}): ${transcript.error ?? "Unknown error"}`,
		);
	}

	const durationMs =
		videoDurationSeconds > 0
			? videoDurationSeconds * 1000
			: (transcript.audio_duration ?? 0) * 1000;
	return serializeEditTranscript(createEditTranscript(transcript, durationMs));
}

async function saveTranscription(
	videoId: string,
	userId: string,
	video: typeof videos.$inferSelect,
	transcription: TranscriptionArtifacts,
) {
	"use step";

	const [bucket] = await Storage.getAccessForVideo(
		decodeStorageVideo(video),
	).pipe(runWorkflowPromise);

	const saved = await db().transaction(async (tx) => {
		const [current] = await tx
			.select()
			.from(videos)
			.where(eq(videos.id, video.id))
			.for("update");
		if (
			!current ||
			current.ownerId !== userId ||
			current.transcriptionStatus !== "PROCESSING" ||
			!matchesTranscriptionSource(current, video)
		)
			return false;
		await bucket
			.putObject(`${userId}/${videoId}/transcription.vtt`, transcription.vtt, {
				contentType: "text/vtt",
			})
			.pipe(runWorkflowPromise);

		// The word transcript must always describe the ORIGINAL media. This pass ran
		// against whatever media is current, so it may only be persisted while the
		// video is un-edited; edited videos keep (or backfill) their own transcript.
		const [edit] = await tx
			.select({ videoId: videoEdits.videoId })
			.from(videoEdits)
			.where(eq(videoEdits.videoId, videoId as Video.VideoId));

		if (edit) {
			console.log(
				`[transcribe] Skipping edit transcript write for edited video ${videoId}`,
			);
		} else {
			await bucket
				.putObject(
					getEditTranscriptObjectKey(userId, videoId),
					encryptEditTranscriptObject(
						transcription.editTranscript,
						userId,
						videoId,
					),
					{ contentType: "application/octet-stream" },
				)
				.pipe(runWorkflowPromise);
		}

		await tx
			.update(videos)
			.set({
				transcriptionStatus: "COMPLETE",
				...(!edit && current.metadata?.editTranscriptInvalidated
					? {
							metadata: sql`JSON_REMOVE(${videos.metadata}, '$.editTranscriptInvalidated')`,
						}
					: {}),
			})
			.where(eq(videos.id, videoId as Video.VideoId));
		return true;
	});
	if (!saved) return false;

	// The canonical transcript supersedes the provisional live transcript, so
	// drop the artifact and its metadata flag. Never fatal: a leftover live
	// artifact is unused once transcriptionStatus is COMPLETE.
	if (
		video.source.type === "desktopSegments" ||
		video.source.type === "desktopMP4"
	) {
		try {
			await bucket
				.deleteObject(getLiveTranscriptObjectKey(userId, videoId))
				.pipe(runWorkflowPromise);
		} catch (error) {
			console.warn(
				`[transcribe] Failed to clean up live transcript for ${videoId}`,
				error,
			);
		}
		await clearLiveTranscriptFlag(videoId);
	}
	return true;
}

async function saveEditTranscriptBackfill(
	videoId: string,
	userId: string,
	requestId: string,
	video: typeof videos.$inferSelect,
	editTranscript: string,
) {
	"use step";

	const [bucket] = await Storage.getAccessForVideo(
		decodeStorageVideo(video),
	).pipe(runWorkflowPromise);

	await db().transaction(async (tx) => {
		const [current] = await tx
			.select()
			.from(videos)
			.where(eq(videos.id, video.id))
			.for("update");
		if (
			!current ||
			current.transcriptionStatus !== "COMPLETE" ||
			current.duration !== video.duration ||
			current.updatedAt.getTime() !== video.updatedAt.getTime() ||
			getEditTranscriptBackfillStatus(current.metadata)?.requestId !== requestId
		)
			return;
		const [upload] = await tx
			.select({ phase: videoUploads.phase })
			.from(videoUploads)
			.where(eq(videoUploads.videoId, video.id))
			.for("update");
		if (upload) return;
		await bucket
			.putObject(
				getEditTranscriptObjectKey(userId, videoId),
				encryptEditTranscriptObject(editTranscript, userId, videoId),
				{
					contentType: "application/octet-stream",
				},
			)
			.pipe(runWorkflowPromise);
		await tx
			.update(videos)
			.set({
				metadata: sql`JSON_REMOVE(COALESCE(${videos.metadata}, JSON_OBJECT()), '$.editTranscriptBackfill', '$.editTranscriptInvalidated')`,
				updatedAt: sql`${videos.updatedAt}`,
			})
			.where(eq(videos.id, video.id));
	});
}

async function saveEditTranscriptBackfillError(
	videoId: string,
	requestId: string,
	video: typeof videos.$inferSelect,
) {
	"use step";

	if (!(await canPersistEditTranscriptBackfill(videoId, requestId, video)))
		return;

	await db()
		.update(videos)
		.set({
			metadata: sql`JSON_SET(COALESCE(${videos.metadata}, JSON_OBJECT()), '$.editTranscriptBackfill.status', 'error')`,
			updatedAt: sql`${videos.updatedAt}`,
		})
		.where(
			and(
				eq(videos.id, videoId as Video.VideoId),
				sql`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.editTranscriptBackfill.requestId')) = ${requestId}`,
			),
		);
}

async function canPersistEditTranscriptBackfill(
	videoId: string,
	requestId: string,
	video: typeof videos.$inferSelect,
) {
	const [[currentVideo], [activeUpload]] = await Promise.all([
		db()
			.select({
				duration: videos.duration,
				metadata: videos.metadata,
				transcriptionStatus: videos.transcriptionStatus,
				updatedAt: videos.updatedAt,
			})
			.from(videos)
			.where(eq(videos.id, videoId as Video.VideoId)),
		db()
			.select({ phase: videoUploads.phase })
			.from(videoUploads)
			.where(eq(videoUploads.videoId, videoId as Video.VideoId))
			.limit(1),
	]);

	return (
		currentVideo?.transcriptionStatus === "COMPLETE" &&
		currentVideo.duration === video.duration &&
		currentVideo.updatedAt.getTime() === video.updatedAt.getTime() &&
		getEditTranscriptBackfillStatus(currentVideo.metadata)?.requestId ===
			requestId &&
		!activeUpload
	);
}

async function cleanupTempAudio(
	videoId: string,
	userId: string,
	video: typeof videos.$inferSelect,
	tempAudioFilename = "audio-temp.mp3",
): Promise<void> {
	"use step";

	const audioKey = `${userId}/${videoId}/${tempAudioFilename}`;

	try {
		const [bucket] = await Storage.getAccessForVideo(
			decodeStorageVideo(video),
		).pipe(runWorkflowPromise);

		await bucket.deleteObject(audioKey).pipe(runWorkflowPromise);
	} catch (error) {
		console.error(
			`[transcribe] Failed to cleanup temp audio file: ${audioKey}`,
			error,
		);
	}
}

async function queueAiGeneration(
	videoId: string,
	userId: string,
): Promise<void> {
	"use step";

	await startAiGeneration(videoId as Video.VideoId, userId);
}

async function _markEnhancedAudioProcessing(videoId: string): Promise<void> {
	"use step";

	const [video] = await db()
		.select({ metadata: videos.metadata })
		.from(videos)
		.where(eq(videos.id, videoId as Video.VideoId));

	const currentMetadata = (video?.metadata as VideoMetadata) || {};

	await db()
		.update(videos)
		.set({
			metadata: {
				...currentMetadata,
				enhancedAudioStatus: "PROCESSING",
			},
		})
		.where(eq(videos.id, videoId as Video.VideoId));
}

async function _enhanceAndSaveAudio(
	videoId: string,
	userId: string,
	audioUrl: string,
	video: typeof videos.$inferSelect,
): Promise<void> {
	"use step";

	console.log(`[transcribe] Starting audio enhancement for video ${videoId}`);

	try {
		const enhancedBuffer = await enhanceAudioFromUrl(audioUrl);
		console.log(
			`[transcribe] Audio enhanced, saving to S3 (${enhancedBuffer.length} bytes)`,
		);

		const [bucket] = await Storage.getAccessForVideo(
			decodeStorageVideo(video),
		).pipe(runWorkflowPromise);

		const enhancedAudioKey = `${userId}/${videoId}/enhanced-audio.${ENHANCED_AUDIO_EXTENSION}`;

		await bucket
			.putObject(enhancedAudioKey, enhancedBuffer, {
				contentType: ENHANCED_AUDIO_CONTENT_TYPE,
			})
			.pipe(runWorkflowPromise);

		const [videoRecord] = await db()
			.select({ metadata: videos.metadata })
			.from(videos)
			.where(eq(videos.id, videoId as Video.VideoId));

		const currentMetadata = (videoRecord?.metadata as VideoMetadata) || {};

		await db()
			.update(videos)
			.set({
				metadata: {
					...currentMetadata,
					enhancedAudioStatus: "COMPLETE",
				},
			})
			.where(eq(videos.id, videoId as Video.VideoId));
	} catch (error) {
		console.error(
			`[transcribe] Audio enhancement failed for video ${videoId}:`,
			error,
		);

		const [video] = await db()
			.select({ metadata: videos.metadata })
			.from(videos)
			.where(eq(videos.id, videoId as Video.VideoId));

		const currentMetadata = (video?.metadata as VideoMetadata) || {};

		await db()
			.update(videos)
			.set({
				metadata: {
					...currentMetadata,
					enhancedAudioStatus: "ERROR",
				},
			})
			.where(eq(videos.id, videoId as Video.VideoId));
	}
}
