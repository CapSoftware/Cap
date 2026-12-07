import { db } from "@cap/database";
import { developerTranscripts, developerVideos } from "@cap/database/schema";
import {
	and,
	asc,
	eq,
	inArray,
	isNotNull,
	isNull,
	lte,
	notExists,
	sql,
} from "drizzle-orm";
import { deleteTranscript } from "@/lib/developer-transcript-store";
import { markDeveloperVideoDeleted } from "@/lib/developer-video-delete";
import { DEVELOPER_VIDEO_LATE_WRITE_HOURS } from "@/lib/developer-video-purge";
import { INFRA_TEST_VIDEO_LIFETIME_MS } from "@/lib/infra-test-mode";

const EXPIRY_BATCH = 200;

// Test videos end 24 hours after they were created. They go through the same
// delete as any other video, so their encodes stop and the purge removes
// their files. Their transcripts are removed by a pass of their own, which
// also covers test videos their owner deleted and retries any that failed.
export async function expireTestDeveloperVideos(
	now: Date = new Date(),
	limit = EXPIRY_BATCH,
) {
	const rows = await db()
		.select({ id: developerVideos.id, appId: developerVideos.appId })
		.from(developerVideos)
		.where(
			and(
				eq(developerVideos.test, true),
				lte(
					developerVideos.createdAt,
					new Date(now.getTime() - INFRA_TEST_VIDEO_LIFETIME_MS),
				),
				isNull(developerVideos.deletedAt),
			),
		)
		.orderBy(asc(developerVideos.createdAt))
		.limit(limit);
	let expired = 0;
	for (const row of rows) {
		try {
			await markDeveloperVideoDeleted(
				{ appId: row.appId, videoId: row.id },
				now,
			);
			expired++;
		} catch (error) {
			console.error("[infra-test-videos] Failed to expire a test video", {
				videoId: row.id,
				error,
			});
		}
	}
	await removeDeletedTestVideoTranscripts(limit);
	return expired;
}

const deletedTestVideo = and(
	eq(developerVideos.id, developerTranscripts.videoId),
	eq(developerVideos.appId, developerTranscripts.appId),
	eq(developerVideos.test, true),
	isNotNull(developerVideos.deletedAt),
);

export async function removeDeletedTestVideoTranscripts(limit = EXPIRY_BATCH) {
	const transcripts = await db()
		.select({ id: developerTranscripts.id, appId: developerTranscripts.appId })
		.from(developerTranscripts)
		.innerJoin(developerVideos, deletedTestVideo)
		.where(
			and(
				eq(developerTranscripts.test, true),
				isNull(developerTranscripts.deletedAt),
			),
		)
		.limit(limit);
	let removed = 0;
	for (const transcript of transcripts) {
		try {
			await deleteTranscript(transcript.appId, transcript.id);
			removed++;
		} catch (error) {
			console.error("[infra-test-videos] Failed to remove a test transcript", {
				transcriptId: transcript.id,
				error,
			});
		}
	}
	return removed;
}

// A test video's row is removed once the purge has deleted its files a second
// time, after the window in which a stopped encode could still write, and
// once none of its transcripts is left.
export async function removePurgedTestDeveloperVideos(limit = EXPIRY_BATCH) {
	const hours = sql.raw(String(DEVELOPER_VIDEO_LATE_WRITE_HOURS));
	const openTranscripts = db()
		.select({ id: developerTranscripts.id })
		.from(developerTranscripts)
		.where(
			and(
				eq(developerTranscripts.videoId, developerVideos.id),
				eq(developerTranscripts.appId, developerVideos.appId),
				isNull(developerTranscripts.deletedAt),
			),
		);
	const rows = await db()
		.select({ id: developerVideos.id })
		.from(developerVideos)
		.where(
			and(
				eq(developerVideos.test, true),
				isNotNull(developerVideos.deletedAt),
				isNotNull(developerVideos.filesDeletedAt),
				sql`${developerVideos.filesDeletedAt} >= ${developerVideos.deletedAt} + INTERVAL ${hours} HOUR`,
				notExists(openTranscripts),
			),
		)
		.limit(limit);
	if (rows.length === 0) return 0;
	const ids = rows.map((row) => row.id);
	await db()
		.delete(developerVideos)
		.where(
			and(inArray(developerVideos.id, ids), eq(developerVideos.test, true)),
		);
	return ids.length;
}
