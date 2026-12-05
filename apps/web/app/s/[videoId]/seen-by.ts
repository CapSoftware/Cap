import { db } from "@cap/database";
import { notifications, users } from "@cap/database/schema";
import { ImageUploads } from "@cap/web-backend";
import type { User } from "@cap/web-domain";
import { and, desc, eq } from "drizzle-orm";
import { Effect } from "effect";
import { runPromise } from "@/lib/server";
import { jsonExtractString } from "@/utils/sql";
import { SEEN_BY_LIMIT, type SeenByViewer } from "./seen-by-types";

/**
 * Signed-in people who opened the owner's Cap, newest first. Reads the view
 * notifications the share page already writes (one per viewer per Cap), so it
 * costs one indexed read and no new bookkeeping.
 */
export async function getSeenBy(
	videoId: string,
	ownerId: User.UserId,
): Promise<SeenByViewer[]> {
	const rows = await db()
		.select({
			id: users.id,
			name: users.name,
			image: users.image,
			seenAt: notifications.createdAt,
		})
		.from(notifications)
		.innerJoin(
			users,
			eq(jsonExtractString(notifications.data, "authorId"), users.id),
		)
		.where(
			and(
				eq(notifications.type, "view"),
				eq(notifications.recipientId, ownerId),
				eq(notifications.videoId, videoId),
			),
		)
		.orderBy(desc(notifications.createdAt))
		.limit(SEEN_BY_LIMIT);

	if (rows.length === 0) return [];

	return Effect.gen(function* () {
		const imageUploads = yield* ImageUploads;
		return yield* Effect.all(
			rows.map((row) =>
				Effect.map(
					row.image
						? imageUploads
								.resolveImageUrl(row.image)
								.pipe(Effect.catchAll(() => Effect.succeed(null)))
						: Effect.succeed(null),
					(image) => ({
						id: row.id,
						name: row.name ?? "Someone",
						image,
						seenAt: row.seenAt,
					}),
				),
			),
			{ concurrency: 6 },
		);
	}).pipe(runPromise);
}
