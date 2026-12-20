import "server-only";

import { db } from "@cap/database";
import { videos, videoTranscriptSearch } from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import {
	buildTranscriptSearchDocument,
	type TranscriptSearchDocument,
} from "@/lib/transcript-search";
import {
	sealTranscriptSearchDocument,
	transcriptSearchTokenColumn,
} from "@/lib/transcript-search-crypto";

type TranscriptSearchVideo = { id: Video.VideoId };

export async function removeTranscriptFromSearch(videoId: Video.VideoId) {
	await db()
		.delete(videoTranscriptSearch)
		.where(eq(videoTranscriptSearch.videoId, videoId));
}

export async function storeTranscriptSearchDocument(
	{ id }: TranscriptSearchVideo,
	document: TranscriptSearchDocument,
) {
	await db().transaction(async (tx) => {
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

		await tx
			.insert(videoTranscriptSearch)
			.values({ videoId: id, ...row })
			.onDuplicateKeyUpdate({ set: row });
	});
}

export async function indexTranscriptForSearch(
	video: TranscriptSearchVideo,
	vtt: string,
) {
	await storeTranscriptSearchDocument(
		video,
		buildTranscriptSearchDocument(vtt),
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
			error: error instanceof Error ? error.message : error,
		});
	}
}
