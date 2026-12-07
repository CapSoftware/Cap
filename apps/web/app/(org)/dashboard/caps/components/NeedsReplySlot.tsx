import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { notifications, users, videos } from "@cap/database/schema";
import { ImageUploads } from "@cap/web-backend";
import { and, desc, eq, inArray, isNull } from "drizzle-orm";
import { Effect } from "effect";
import { runPromise } from "@/lib/server";
import { jsonExtractString } from "@/utils/sql";
import { formatShortAgo } from "./format-short-ago";
import { NeedsReply, type NeedsReplyItem } from "./NeedsReply";

// One row past what is shown says whether there are more, without a count
// query.
const SHOWN = 3;
const LIMIT = SHOWN + 1;

export async function NeedsReplySlot() {
	const user = await getCurrentUser();
	if (!user?.activeOrganizationId) return null;

	const rows = await db()
		.select({
			id: notifications.id,
			type: notifications.type,
			data: notifications.data,
			videoId: notifications.videoId,
			createdAt: notifications.createdAt,
			authorName: users.name,
			authorImage: users.image,
			videoTitle: videos.name,
		})
		.from(notifications)
		.innerJoin(
			users,
			eq(jsonExtractString(notifications.data, "authorId"), users.id),
		)
		.innerJoin(videos, eq(notifications.videoId, videos.id))
		.where(
			and(
				eq(notifications.recipientId, user.id),
				eq(notifications.orgId, user.activeOrganizationId),
				isNull(notifications.readAt),
				inArray(notifications.type, ["comment", "reply"]),
			),
		)
		.orderBy(desc(notifications.createdAt))
		.limit(LIMIT)
		.catch((error: unknown) => {
			console.error("[needs-reply] Could not load comments", {
				error: error instanceof Error ? error.message : String(error),
			});
			return null;
		});
	if (!rows || rows.length === 0) return null;
	const hasMore = rows.length > SHOWN;

	const now = Date.now();
	const items = await Effect.gen(function* () {
		const imageUploads = yield* ImageUploads;
		return yield* Effect.all(
			rows.flatMap((row) => {
				const comment = row.data.comment;
				if (!comment || !row.videoId) return [];
				const videoId = row.videoId;
				return [
					Effect.map(
						row.authorImage
							? imageUploads
									.resolveImageUrl(row.authorImage)
									.pipe(Effect.catchAll(() => Effect.succeed(null)))
							: Effect.succeed(null),
						(authorImage): NeedsReplyItem => ({
							id: row.id,
							href:
								row.type === "reply"
									? `/s/${videoId}?reply=${comment.id}`
									: `/s/${videoId}?comment=${comment.id}`,
							authorName: row.authorName ?? "Someone",
							authorImage,
							videoTitle: row.videoTitle,
							content: comment.content,
							ago: formatShortAgo(row.createdAt, now),
						}),
					),
				];
			}),
			{ concurrency: SHOWN },
		);
	}).pipe(runPromise);

	if (items.length === 0) return null;
	return <NeedsReply items={items} hasMore={hasMore} />;
}
