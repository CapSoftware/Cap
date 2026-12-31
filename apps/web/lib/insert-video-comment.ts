import { db } from "@cap/database";
import { comments, videos } from "@cap/database/schema";
import { eq } from "drizzle-orm";

import { playbackKey, samePlayback } from "./comment-playback";
export { playbackKey };

export function insertVideoComment(
	comment: typeof comments.$inferInsert,
	expected: {
		outputKey?: string;
		discardStaleUpload?: () => Promise<void>;
		ownerId?: string;
		bucket?: string | null;
		integration?: string | null;
	},
) {
	return db().transaction(async (tx) => {
		const [video] = await tx
			.select({
				id: videos.id,
				source: videos.source,
				ownerId: videos.ownerId,
				bucket: videos.bucket,
				integration: videos.storageIntegrationId,
			})
			.from(videos)
			.where(eq(videos.id, comment.videoId))
			.for("share");
		if (!video) throw new Error("Video not found");
		if (
			expected.ownerId !== undefined &&
			(video.ownerId !== expected.ownerId ||
				(video.bucket ?? null) !== expected.bucket ||
				(video.integration ?? null) !== expected.integration)
		)
			throw new Error(
				"Video was transferred. Please upload the attachment again.",
			);
		if (
			comment.timestamp != null &&
			!samePlayback(
				comment.videoId,
				expected.outputKey,
				playbackKey(video.source),
			)
		) {
			if (expected.discardStaleUpload && comment.id) {
				const [saved] = await tx
					.select({ id: comments.id })
					.from(comments)
					.where(eq(comments.id, comment.id))
					.for("update");
				if (!saved) await expected.discardStaleUpload();
			}
			throw new Error("Video was edited. Refresh before commenting.");
		}
		await tx.insert(comments).values(comment);
	});
}
