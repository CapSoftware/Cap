import { db } from "@cap/database";
import { subscriptionRetention, users, videos } from "@cap/database/schema";
import { CAP_PAUSE_STARTS_AT_METADATA } from "@cap/utils";
import type { User, Video } from "@cap/web-domain";
import { and, eq, lt } from "drizzle-orm";
import type Stripe from "stripe";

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

export async function savePause(
	userId: User.UserId,
	pause: { subscriptionId: string; startsAt: number; resumesAt: number },
) {
	const values = {
		pauseSubscriptionId: pause.subscriptionId,
		pauseStartsAt: new Date(pause.startsAt * 1000),
		pauseResumesAt: new Date(pause.resumesAt * 1000),
		pauseReminderSentAt: null,
	};
	await db()
		.insert(subscriptionRetention)
		.values({ userId, ...values })
		.onDuplicateKeyUpdate({ set: values });
}

// Only a pause chosen in Cap carries its start date, so a pause set
// elsewhere leaves the record alone. Unchanged dates keep the reminder mark.
export async function recordPauseFromStripe(
	userId: User.UserId,
	subscription: Pick<
		Stripe.Subscription,
		"id" | "pause_collection" | "metadata"
	>,
) {
	const resumesAt = subscription.pause_collection?.resumes_at;
	const startsAt = Number(
		subscription.metadata?.[CAP_PAUSE_STARTS_AT_METADATA],
	);
	if (!resumesAt || !Number.isFinite(startsAt) || startsAt <= 0) return;
	const [current] = await db()
		.select({
			subscriptionId: subscriptionRetention.pauseSubscriptionId,
			startsAt: subscriptionRetention.pauseStartsAt,
			resumesAt: subscriptionRetention.pauseResumesAt,
		})
		.from(subscriptionRetention)
		.where(eq(subscriptionRetention.userId, userId))
		.limit(1);
	if (
		current?.subscriptionId === subscription.id &&
		current.startsAt?.getTime() === startsAt * 1000 &&
		current.resumesAt?.getTime() === resumesAt * 1000
	)
		return;
	await savePause(userId, {
		subscriptionId: subscription.id,
		startsAt,
		resumesAt,
	});
}
