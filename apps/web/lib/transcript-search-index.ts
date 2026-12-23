import "server-only";

import { db } from "@cap/database";
import { videos, videoTranscriptSearch } from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { and, eq, ne } from "drizzle-orm";
import {
	buildTranscriptSearchDocument,
	type TranscriptSearchDocument,
	transcriptSearchFailure,
} from "@/lib/transcript-search";
import {
	sealTranscriptSearchDocument,
	transcriptSearchTokenColumn,
} from "@/lib/transcript-search-crypto";

type TranscriptSearchVideo = { id: Video.VideoId };
type Transaction = Parameters<
	Parameters<ReturnType<typeof db>["transaction"]>[0]
>[0];

export async function removeTranscriptFromSearch(videoId: Video.VideoId) {
	await db()
		.delete(videoTranscriptSearch)
		.where(eq(videoTranscriptSearch.videoId, videoId));
}

export async function storeTranscriptSearchDocument(
	{ id }: TranscriptSearchVideo,
	document: TranscriptSearchDocument,
	mode: "replace" | "backfill" = "replace",
	transaction?: Transaction,
) {
	const write = async (tx: Transaction) => {
		const [video] = await tx
			.select({
				orgId: videos.orgId,
				bucket: videos.bucket,
				storageIntegrationId: videos.storageIntegrationId,
			})
			.from(videos)
			.where(eq(videos.id, id))
			.for("share");

		if (!video || video.bucket || video.storageIntegrationId) {
			await tx
				.delete(videoTranscriptSearch)
				.where(eq(videoTranscriptSearch.videoId, id));
			return;
		}

		const row = document.content
			? {
					organizationId: video.orgId,
					tokens: transcriptSearchTokenColumn(video.orgId, document.content),
					sealed: sealTranscriptSearchDocument(document, video.orgId, id),
				}
			: { organizationId: video.orgId, tokens: "", sealed: "" };

		if (mode === "replace") {
			await tx
				.insert(videoTranscriptSearch)
				.values({ videoId: id, ...row })
				.onDuplicateKeyUpdate({ set: row });
			return;
		}

		const [inserted] = await tx
			.insert(videoTranscriptSearch)
			.ignore()
			.values({ videoId: id, ...row });
		if (inserted.affectedRows > 0) return;
		await tx
			.update(videoTranscriptSearch)
			.set(row)
			.where(
				and(
					eq(videoTranscriptSearch.videoId, id),
					ne(videoTranscriptSearch.organizationId, video.orgId),
				),
			);
	};

	if (transaction) await write(transaction);
	else await db().transaction(write);
}

export async function indexTranscriptForSearch(
	video: TranscriptSearchVideo,
	vtt: string,
	mode: "replace" | "backfill" = "replace",
	transaction?: Transaction,
) {
	await storeTranscriptSearchDocument(
		video,
		buildTranscriptSearchDocument(vtt),
		mode,
		transaction,
	);
}

export async function indexTranscriptForSearchSafely(
	video: TranscriptSearchVideo,
	vtt: string,
) {
	try {
		await indexTranscriptForSearch(video, vtt);
	} catch (error) {
		console.error("[transcript-search] Failed to index transcript", {
			videoId: video.id,
			error: transcriptSearchFailure(error),
		});
		// Words edited out of a transcript must not stay searchable. The backfill
		// adds the video back.
		await removeTranscriptFromSearch(video.id).catch(() => {});
	}
}
