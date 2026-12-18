"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { videos } from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import {
	and,
	eq,
	gt,
	inArray,
	isNotNull,
	isNull,
	lte,
	ne,
	or,
	sql,
} from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { MAX_ARCHIVE_ITEMS } from "@/lib/video-archive";

function affectedRows(result: unknown) {
	const header = Array.isArray(result) ? result[0] : result;
	return (header as { affectedRows?: number } | undefined)?.affectedRows ?? 0;
}

// Archiving only hides a Cap from its owner's library. The share link, space
// and organization sharing, comments and files all stay exactly as they were,
// so only the owner may do it and nothing else is touched.
export async function setVideosArchived(input: {
	videoIds: Video.VideoId[];
	archived: boolean;
}) {
	const user = await getCurrentUser();
	if (!user) throw new Error("Unauthorized");

	const videoIds = Array.isArray(input.videoIds)
		? [...new Set(input.videoIds.filter((id) => typeof id === "string"))]
		: [];
	if (videoIds.length === 0) return { updated: 0 };
	if (videoIds.length > MAX_ARCHIVE_ITEMS)
		throw new Error(`You can archive up to ${MAX_ARCHIVE_ITEMS} Caps at once`);
	const archived = input.archived === true;

	const now = new Date();
	const notDueDelete = or(
		isNull(videos.linkExpiresAt),
		gt(videos.linkExpiresAt, now),
		isNull(videos.linkExpiryAction),
		ne(videos.linkExpiryAction, "delete"),
	);
	const result = await db()
		.update(videos)
		.set({
			archivedAt: archived ? now : null,
			updatedAt: sql`${videos.updatedAt}`,
		})
		.where(
			and(
				eq(videos.ownerId, user.id),
				inArray(videos.id, videoIds),
				archived ? isNull(videos.archivedAt) : isNotNull(videos.archivedAt),
				notDueDelete,
			),
		);

	if (!archived) {
		await db()
			.update(videos)
			.set({
				linkExpiresAt: null,
				linkExpiryAction: null,
				updatedAt: sql`${videos.updatedAt}`,
			})
			.where(
				and(
					eq(videos.ownerId, user.id),
					inArray(videos.id, videoIds),
					eq(videos.linkExpiryAction, "archive"),
					lte(videos.linkExpiresAt, now),
				),
			);
	}

	revalidatePath("/dashboard/caps");
	revalidatePath("/dashboard/caps/archived");
	revalidatePath("/dashboard/folder/[id]", "page");
	return { updated: affectedRows(result) };
}
