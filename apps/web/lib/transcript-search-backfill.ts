import "server-only";

import { db } from "@cap/database";
import { videos, videoTranscriptSearch } from "@cap/database/schema";
import { Storage } from "@cap/web-backend/src/Storage/index";
import type { Video } from "@cap/web-domain";
import { and, asc, eq, gt, isNull, ne, or } from "drizzle-orm";
import { Option } from "effect";
import { transcriptSearchFailure } from "@/lib/transcript-search";
import { openTranscriptSearchDocument } from "@/lib/transcript-search-crypto";
import {
	indexTranscriptForSearch,
	storeTranscriptSearchDocument,
} from "@/lib/transcript-search-index";
import { decodeStorageVideo } from "@/lib/video-storage";
import { runWorkflowPromise } from "@/lib/workflow-runtime";

export const TRANSCRIPT_SEARCH_BACKFILL_BATCH_SIZE = 50;

export type TranscriptSearchBackfillBatch = {
	scanned: number;
	indexed: number;
	rekeyed: number;
	missing: number;
	failed: number;
	nextCursor: string | null;
};

type Outcome = "indexed" | "rekeyed" | "missing";

async function backfillVideo(
	video: typeof videos.$inferSelect,
	existing: { organizationId: string; sealed: string } | null,
): Promise<Outcome> {
	if (existing) {
		const document = openTranscriptSearchDocument(
			existing.sealed,
			existing.organizationId,
			video.id,
		);
		if (document) {
			await storeTranscriptSearchDocument(video, document, "backfill");
			return "rekeyed";
		}
	}

	const [bucket] = await Storage.getAccessForVideo(
		decodeStorageVideo(video),
	).pipe(runWorkflowPromise);
	const vtt = await bucket
		.getObject(`${video.ownerId}/${video.id}/transcription.vtt`)
		.pipe(runWorkflowPromise);

	await indexTranscriptForSearch(
		video,
		Option.getOrElse(vtt, () => ""),
		"backfill",
	);
	return Option.isSome(vtt) ? "indexed" : "missing";
}

export async function backfillTranscriptSearchBatch(
	cursor: string | null,
	limit = TRANSCRIPT_SEARCH_BACKFILL_BATCH_SIZE,
): Promise<TranscriptSearchBackfillBatch> {
	const rows = await db()
		.select({
			video: videos,
			organizationId: videoTranscriptSearch.organizationId,
			sealed: videoTranscriptSearch.sealed,
		})
		.from(videos)
		.leftJoin(
			videoTranscriptSearch,
			eq(videoTranscriptSearch.videoId, videos.id),
		)
		.where(
			and(
				cursor ? gt(videos.id, cursor as Video.VideoId) : undefined,
				eq(videos.transcriptionStatus, "COMPLETE"),
				isNull(videos.bucket),
				isNull(videos.storageIntegrationId),
				or(
					isNull(videoTranscriptSearch.videoId),
					ne(videoTranscriptSearch.organizationId, videos.orgId),
				),
			),
		)
		.orderBy(asc(videos.id))
		.limit(limit);

	const batch: TranscriptSearchBackfillBatch = {
		scanned: rows.length,
		indexed: 0,
		rekeyed: 0,
		missing: 0,
		failed: 0,
		nextCursor: rows.length === limit ? (rows.at(-1)?.video.id ?? null) : null,
	};

	for (const row of rows) {
		try {
			const outcome = await backfillVideo(
				row.video,
				row.organizationId !== null && row.sealed !== null
					? { organizationId: row.organizationId, sealed: row.sealed }
					: null,
			);
			batch[outcome] += 1;
		} catch (error) {
			batch.failed += 1;
			console.error("[transcript-search] Failed to backfill transcript", {
				videoId: row.video.id,
				error: transcriptSearchFailure(error),
			});
		}
	}

	return batch;
}
