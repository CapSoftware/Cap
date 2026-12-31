import { db } from "@cap/database";
import { organizations, videos, videoUploads } from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import type { User, Video } from "@cap/web-domain";
import { and, eq, isNull, sql } from "drizzle-orm";
import { start } from "workflow/api";
import { isMediaProcessingSuspended } from "@/lib/media-processing-policy";
import {
	matchesAdminReplacement,
	pendingReplacementTranscription,
} from "@/lib/transcription-claim";
import { transcribeVideoWorkflow } from "@/workflows/transcribe";

type TranscribeResult = {
	success: boolean;
	message: string;
};

export type TranscribeVideoOptions = {
	/**
	 * The recording's segments are fully uploaded but post-processing (the mux
	 * into result.mp4) has not finished. Skips the active-upload guard — the
	 * upload row is in "processing" during the mux — and makes the workflow
	 * transcribe straight from the segment audio, deferring back to the normal
	 * post-mux queue if that isn't possible.
	 */
	earlyFromSegments?: boolean;
};

const TRANSCRIPTION_ALREADY_HANDLED_MESSAGE =
	"Transcription already completed, in progress, or awaiting manual retry";

/** How recently a live-transcription claim must have been stamped to defer
 * to it. Chunks stamp every ~10s; 3 minutes tolerates long retries without
 * letting a dead workflow block transcription forever. */
const LIVE_CLAIM_FRESHNESS_MS = 3 * 60 * 1000;

const getAffectedRows = (result: unknown) => {
	if (Array.isArray(result)) {
		return (
			(result[0] as { affectedRows?: number } | undefined)?.affectedRows ?? 0
		);
	}

	return (result as { affectedRows?: number } | undefined)?.affectedRows ?? 0;
};

export async function transcribeVideo(
	videoId: Video.VideoId,
	userId: string,
	aiGenerationEnabled = false,
	options: TranscribeVideoOptions = {},
): Promise<TranscribeResult> {
	if (!serverEnv().ASSEMBLY_API_KEY) {
		return {
			success: false,
			message: "Missing necessary environment variables",
		};
	}

	if (!userId || !videoId) {
		return {
			success: false,
			message: "userId or videoId not supplied",
		};
	}

	if (await isMediaProcessingSuspended(userId as User.UserId)) {
		return {
			success: false,
			message: "Transcription is unavailable for this account",
		};
	}

	const query = await db()
		.select({
			video: videos,
			settings: videos.settings,
			orgSettings: organizations.settings,
		})
		.from(videos)
		.leftJoin(organizations, eq(videos.orgId, organizations.id))
		.where(eq(videos.id, videoId));

	if (query.length === 0) {
		return { success: false, message: "Video does not exist" };
	}

	const result = query[0];
	if (!result || !result.video) {
		return { success: false, message: "Video information is missing" };
	}

	const { video } = result;

	if (!video) {
		return { success: false, message: "Video information is missing" };
	}

	const adminReplacementId = video.metadata?.adminReplacementId;
	const sameRecording = and(
		eq(videos.id, videoId),
		matchesAdminReplacement(adminReplacementId),
	);
	if (
		video.settings?.disableTranscript ??
		result.orgSettings?.disableTranscript
	) {
		console.log(
			`[transcribeVideo] Transcription disabled for video ${videoId}`,
		);
		try {
			await db()
				.update(videos)
				.set({ transcriptionStatus: "SKIPPED" })
				.where(sameRecording);
		} catch (err) {
			console.error(`[transcribeVideo] Failed to mark as skipped:`, err);
			return {
				success: false,
				message: "Transcription disabled, but failed to update status",
			};
		}
		return {
			success: true,
			message: "Transcription disabled for video — skipping transcription",
		};
	}

	const pendingReplacement =
		!!adminReplacementId &&
		video.transcriptionStatus === "PROCESSING" &&
		video.metadata?.replacementTranscriptionPending === true;
	if (
		video.transcriptionStatus === "COMPLETE" ||
		(video.transcriptionStatus === "PROCESSING" && !pendingReplacement) ||
		video.transcriptionStatus === "SKIPPED" ||
		video.transcriptionStatus === "NO_AUDIO" ||
		video.transcriptionStatus === "ERROR"
	) {
		return {
			success: true,
			message: TRANSCRIPTION_ALREADY_HANDLED_MESSAGE,
		};
	}

	// A live transcription that is provably still running (its claim is
	// freshness-stamped every chunk) is seconds away from promoting itself to
	// canonical; claiming now would race it and transcribe the same audio
	// twice. A stale stamp means the workflow died - proceed normally. The
	// live workflow's own full-pass fallback uses earlyFromSegments, which is
	// exempt so it can never deadlock against its opener.
	if (!options.earlyFromSegments) {
		const live = video.metadata?.liveTranscript;
		const stampedAt = live?.updatedAt ? Date.parse(live.updatedAt) : Number.NaN;
		if (
			live?.status === "active" &&
			Number.isFinite(stampedAt) &&
			Date.now() - stampedAt < LIVE_CLAIM_FRESHNESS_MS
		) {
			return {
				success: true,
				message: "Live transcription in progress",
			};
		}
	}

	if (!options.earlyFromSegments) {
		const upload = await db()
			.select({ phase: videoUploads.phase })
			.from(videoUploads)
			.where(eq(videoUploads.videoId, videoId))
			.limit(1);

		if (
			upload[0]?.phase === "uploading" ||
			upload[0]?.phase === "processing" ||
			upload[0]?.phase === "generating_thumbnail"
		) {
			return {
				success: true,
				message: "Video upload is still in progress",
			};
		}
	}

	const queuedAt = video.metadata?.transcribeOnView
		? new Date().toISOString()
		: null;

	const metadata = pendingReplacement
		? sql`JSON_REMOVE(${videos.metadata}, '$.replacementTranscriptionPending')`
		: sql`COALESCE(${videos.metadata}, JSON_OBJECT())`;
	const claimable = pendingReplacement
		? and(
				eq(videos.transcriptionStatus, "PROCESSING"),
				pendingReplacementTranscription(),
			)
		: isNull(videos.transcriptionStatus);
	let claimed = false;
	try {
		const transitionResult = await db()
			.update(videos)
			.set({
				transcriptionStatus: "PROCESSING",
				...(queuedAt
					? {
							metadata: sql`JSON_SET(${metadata}, '$.transcriptionQueuedAt', ${queuedAt})`,
						}
					: pendingReplacement
						? { metadata }
						: {}),
			})
			.where(and(sameRecording, claimable));

		if (getAffectedRows(transitionResult) === 0) {
			return {
				success: true,
				message: TRANSCRIPTION_ALREADY_HANDLED_MESSAGE,
			};
		}

		claimed = true;
		console.log(
			`[transcribeVideo] Triggering transcription workflow for video ${videoId}`,
		);

		await start(transcribeVideoWorkflow, [
			{
				videoId,
				userId,
				aiGenerationEnabled,
				...(adminReplacementId ? { adminReplacementId } : {}),
				...(options.earlyFromSegments ? { earlyFromSegments: true } : {}),
				...(queuedAt ? { queuedAt } : {}),
			},
		]);

		return {
			success: true,
			message: "Transcription workflow started",
		};
	} catch (error) {
		console.error("[transcribeVideo] Failed to trigger workflow:", error);

		if (claimed)
			await db()
				.update(videos)
				.set(
					pendingReplacement
						? {
								metadata: sql`JSON_SET(JSON_REMOVE(${videos.metadata}, '$.transcriptionQueuedAt'), '$.replacementTranscriptionPending', CAST('true' AS JSON))`,
							}
						: { transcriptionStatus: null },
				)
				.where(
					and(sameRecording, eq(videos.transcriptionStatus, "PROCESSING")),
				);

		return {
			success: false,
			message: "Failed to start transcription workflow",
		};
	}
}
