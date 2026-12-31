import { db } from "@cap/database";
import { comments, videos } from "@cap/database/schema";
import { eq } from "drizzle-orm";

export function insertVideoComment(comment: typeof comments.$inferInsert) {
	return db().transaction(async (tx) => {
		const [video] = await tx
			.select({ id: videos.id })
			.from(videos)
			.where(eq(videos.id, comment.videoId))
			.for("share");
		if (!video) throw new Error("Video not found");
		await tx.insert(comments).values(comment);
	});
}
