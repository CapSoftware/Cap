import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { notifications, users, videos } from "@cap/database/schema";
import { ImageUploads } from "@cap/web-backend";
import { and, desc, eq, inArray, isNull } from "drizzle-orm";
import { Effect } from "effect";
import { runPromise } from "@/lib/server";
import { jsonExtractString } from "@/utils/sql";
import { NeedsReply, type NeedsReplyItem } from "./NeedsReply";

const LIMIT = 3;

function ago(date: Date, now: number) {
	const minutes = Math.max(0, Math.round((now - date.getTime()) / 60_000));
	if (minutes < 1) return "just now";
	if (minutes < 60) return `${minutes}m ago`;
	const hours = Math.round(minutes / 60);
	if (hours < 24) return `${hours}h ago`;
	const days = Math.round(hours / 24);
	if (days < 30) return `${days}d ago`;
	return date.toLocaleDateString("en-US", { month: "short", day: "numeric" });
}

/**
 * Unread comments and replies from teammates, newest first. One indexed read
 * of the notifications the bell already shows, streamed in under the page
 * header so it never holds up the library.
 */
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
							ago: ago(row.createdAt, now),
						}),
					),
				];
			}),
			{ concurrency: LIMIT },
		);
	}).pipe(runPromise);

	if (items.length === 0) return null;
	return <NeedsReply items={items} />;
}
