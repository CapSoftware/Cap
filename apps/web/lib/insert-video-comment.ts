import { db } from "@cap/database";
import { comments, mediaProcessingBudgets, videos } from "@cap/database/schema";
import { eq } from "drizzle-orm";

import { samePlayback } from "./comment-playback";

export async function insertVideoComment(
	comment: typeof comments.$inferInsert,
	expected: {
		source: unknown;
		upload?: {
			expiresAt: number;
			discard: () => Promise<void>;
			ownerId: string;
			bucket: string | null;
			integration: string | null;
		};
	},
) {
	const { upload } = expected;
	const discard = await db().transaction(async (tx) => {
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
			.for(upload ? "update" : "share");
		if (!video) throw new Error("Video not found");
		if (
			upload &&
			(video.ownerId !== upload.ownerId ||
				(video.bucket ?? null) !== upload.bucket ||
				(video.integration ?? null) !== upload.integration)
		)
			throw new Error(
				"Video was transferred. Please upload the attachment again.",
			);

		const stale =
			comment.timestamp != null &&
			!samePlayback(comment.videoId, expected.source, video.source);
		if (upload) {
			// A retry may already have verified the object. A zero allowance in the
			// expiring media budget retires this upload until its token expires.
			const id = `discarded-comment:${comment.videoId}:${comment.id}`;
			const [retired] = await tx
				.select({ id: mediaProcessingBudgets.id })
				.from(mediaProcessingBudgets)
				.where(eq(mediaProcessingBudgets.id, id))
				.limit(1);
			if (upload.expiresAt <= Date.now())
				throw new Error("Invalid upload token");
			if (retired) throw new Error("Upload not found");
			if (stale && comment.id) {
				const [saved] = await tx
					.select({ id: comments.id })
					.from(comments)
					.where(eq(comments.id, comment.id))
					.for("update");
				if (!saved) {
					await tx.insert(mediaProcessingBudgets).values({
						id,
						limitBytes: 0,
						expiresAt: new Date(upload.expiresAt),
					});
					return upload.discard;
				}
			}
		}
		if (stale) throw new Error("Video was edited. Refresh before commenting.");
		await tx.insert(comments).values(comment);
	});
	if (discard) {
		await discard();
		throw new Error("Video was edited. Refresh before commenting.");
	}
}
