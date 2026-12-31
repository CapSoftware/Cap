import { db } from "@cap/database";
import { comments, mediaProcessingBudgets, videos } from "@cap/database/schema";
import { eq, inArray } from "drizzle-orm";

import { lockPlaybackGeneration } from "./comment-generation";
import { samePlayback } from "./comment-playback";

export async function insertVideoComment(
	comment: typeof comments.$inferInsert,
	expected: {
		source: unknown;
		generation: string | null;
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
	const edited = "Video was edited. Refresh before commenting.";
	const rejection = await db().transaction(async (tx) => {
		const generation = await lockPlaybackGeneration(
			tx,
			comment.videoId,
			expected.source,
			comment.timestamp,
		);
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
			!samePlayback(
				comment.videoId,
				expected.source,
				video.source,
				expected.generation,
				generation,
			);
		if (upload) {
			const suffix = `${comment.videoId}:${comment.id}`;
			const discarded = `discarded-comment:${suffix}`;
			const consumed = `consumed-comment:${suffix}`;
			const [marker] = await tx
				.select({ id: mediaProcessingBudgets.id })
				.from(mediaProcessingBudgets)
				.where(inArray(mediaProcessingBudgets.id, [discarded, consumed]))
				.limit(1);
			const expired = upload.expiresAt <= Date.now();
			const unavailable = expired ? "Invalid upload token" : "Upload not found";
			if (marker?.id === consumed) throw new Error(unavailable);
			const discardReason = expired ? unavailable : stale ? edited : null;
			if (discardReason || marker) {
				const [saved] = await tx
					.select({ id: comments.id })
					.from(comments)
					.where(eq(comments.id, comment.id))
					.for("update");
				if (saved) throw new Error(discardReason ?? unavailable);
				if (marker) return unavailable;
			}
			// A second request can finish HEAD before the first comment is saved
			// and deleted. The token must remain spent even after its row is gone.
			await tx.insert(mediaProcessingBudgets).values({
				id: discardReason ? discarded : consumed,
				limitBytes: 0,
				expiresAt: new Date(upload.expiresAt),
			});
			if (discardReason) return discardReason;
		} else if (stale) throw new Error(edited);
		await tx.insert(comments).values(comment);
	});
	if (rejection) {
		await upload?.discard();
		throw new Error(rejection);
	}
}
