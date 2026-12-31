import type { db } from "@cap/database";
import { videos } from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";

type Transaction = Parameters<
	Parameters<ReturnType<typeof db>["transaction"]>[0]
>[0];

export async function lockVideoForCommentDeletion(
	tx: Transaction,
	videoId: Video.VideoId,
) {
	// Recording deletion takes this lock exclusively before removing notifications and comments.
	await tx
		.select({ id: videos.id })
		.from(videos)
		.where(eq(videos.id, videoId))
		.for("share");
}
