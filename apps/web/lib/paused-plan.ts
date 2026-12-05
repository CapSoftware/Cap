import { db } from "@cap/database";
import { subscriptionRetention, users, videos } from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { and, eq, lt } from "drizzle-orm";

// Pausing keeps everything the owner made while they were paying shareable;
// free plan limits only reach videos made once the pause began. Only called
// when a free plan limit would otherwise hold a video, so the common path
// never pays for it.
export async function videoPredatesOwnerPause(
	videoId: Video.VideoId,
): Promise<boolean> {
	const [row] = await db()
		.select({ id: videos.id })
		.from(videos)
		.innerJoin(users, eq(users.id, videos.ownerId))
		.innerJoin(
			subscriptionRetention,
			eq(subscriptionRetention.userId, videos.ownerId),
		)
		.where(
			and(
				eq(videos.id, videoId),
				eq(users.stripeSubscriptionStatus, "paused"),
				lt(videos.createdAt, subscriptionRetention.pauseStartsAt),
			),
		)
		.limit(1);
	return Boolean(row);
}
