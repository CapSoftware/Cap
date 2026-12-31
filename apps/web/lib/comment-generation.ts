import type { db } from "@cap/database";
import { videoProcessingJobs } from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { eq, sql } from "drizzle-orm";

type Transaction = Parameters<
	Parameters<ReturnType<typeof db>["transaction"]>[0]
>[0];

export function playbackGeneration(videoId: Video.VideoId) {
	return sql<
		string | null
	>`(select ${videoProcessingJobs.generation} from ${videoProcessingJobs} where ${videoProcessingJobs.videoId} = ${videoId})`;
}

export async function lockPlaybackGeneration(
	tx: Transaction,
	videoId: Video.VideoId,
	source: unknown,
	timestamp: number | null | undefined,
) {
	if (
		timestamp == null ||
		!source ||
		typeof source !== "object" ||
		!("type" in source) ||
		source.type !== "desktopSegments"
	)
		return null;
	// Segment publication takes the job lock before the video lock.
	const [job] = await tx
		.select({ generation: videoProcessingJobs.generation })
		.from(videoProcessingJobs)
		.where(eq(videoProcessingJobs.videoId, videoId))
		.for("share");
	return job?.generation ?? null;
}
