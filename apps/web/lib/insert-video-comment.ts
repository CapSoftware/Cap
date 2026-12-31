import { db } from "@cap/database";
import { comments, videos } from "@cap/database/schema";
import { eq } from "drizzle-orm";

export function playbackKey(source: unknown) {
	return source &&
		typeof source === "object" &&
		"outputKey" in source &&
		typeof source.outputKey === "string"
		? source.outputKey
		: undefined;
}
export function insertVideoComment(
	comment: typeof comments.$inferInsert,
	expected: {
		outputKey?: string;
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
			comment.timestamp != null &&
			playbackKey(video.source) !== expected.outputKey
		)
			throw new Error("Video was edited. Refresh before commenting.");
		if (
			expected.ownerId !== undefined &&
			(video.ownerId !== expected.ownerId ||
				(video.bucket ?? null) !== expected.bucket ||
				(video.integration ?? null) !== expected.integration)
		)
			throw new Error(
				"Video was transferred. Please upload the attachment again.",
			);
		await tx.insert(comments).values(comment);
	});
}
