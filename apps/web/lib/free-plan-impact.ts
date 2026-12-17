import "server-only";

import { db } from "@cap/database";
import {
	importedVideos,
	organizations,
	users,
	videos,
} from "@cap/database/schema";
import { type User, Video } from "@cap/web-domain";
import { and, asc, eq, gte, sql } from "drizzle-orm";
import { alias } from "drizzle-orm/mysql-core";
import {
	desktopLimitAppliesTo,
	exceedsFreePlanMeasuredDuration,
	FREE_PLAN_MEASURED_DURATION_ENFORCED_FROM,
	hasProPlan,
} from "@/lib/free-plan-duration";

const organizationOwner = alias(users, "organization_owner");

const MAX_VIDEOS_COUNTED = 5000;

export type FreePlanImpactVideo = {
	id: string;
	ownerId: string;
	createdAt: Date;
	isScreenshot: boolean;
	isNote: boolean;
	imported: boolean;
	source: { type: string; outputKey?: string };
	metadata?: { desktopClient?: { stopsAtFreeLimit?: true } } | null;
	seconds: number | null;
	organizationOwnerIsPro: boolean;
};

const monthKey = (date: Date) =>
	`${date.getUTCFullYear()}-${date.getUTCMonth()}`;

// Mirrors isVideoOverShareableLinkLimit and isVideoOverFreePlanDuration for
// an owner who is no longer Pro. Rows must be ordered by createdAt then id.
// A Pro organization owner lifts the length limit for videos in that
// organization, so those stay out of the count. A shared note counts toward
// the allowance but has no length limit.
export function videosLockedOnFreePlan(rows: FreePlanImpactVideo[]): number {
	const counted = new Map<string, number>();
	let locked = 0;
	for (const video of rows) {
		if (
			video.isScreenshot ||
			video.imported ||
			video.createdAt < Video.SHAREABLE_LINK_LIMIT_ENFORCED_FROM
		)
			continue;
		const key = monthKey(video.createdAt);
		const earlier = counted.get(key) ?? 0;
		counted.set(key, earlier + 1);
		const overQuota = earlier >= Video.FREE_PLAN_SHAREABLE_LINKS_PER_MONTH;
		const overLength =
			!video.isNote &&
			video.createdAt >= FREE_PLAN_MEASURED_DURATION_ENFORCED_FROM &&
			!video.organizationOwnerIsPro &&
			exceedsFreePlanMeasuredDuration(video.seconds) &&
			desktopLimitAppliesTo(video);
		if (overQuota || overLength) locked += 1;
	}
	return locked;
}

export async function countVideosLockedOnFreePlan(
	userId: User.UserId,
): Promise<number | null> {
	const rows = await db()
		.select({
			id: videos.id,
			ownerId: videos.ownerId,
			createdAt: videos.createdAt,
			isScreenshot: videos.isScreenshot,
			isNote: videos.isNote,
			source: videos.source,
			duration: videos.duration,
			measured: sql<
				number | string | null
			>`JSON_EXTRACT(${videos.metadata}, '$.freePlanMeasure.seconds')`,
			stoppedAtFreeLimit: sql<
				string | null
			>`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.desktopClient.stopsAtFreeLimit'))`,
			imported: sql<number>`EXISTS (SELECT 1 FROM ${importedVideos} WHERE ${importedVideos.id} = ${videos.id})`,
			organizationOwnerId: organizations.ownerId,
			organizationOwnerStatus: organizationOwner.stripeSubscriptionStatus,
			organizationOwnerThirdParty:
				organizationOwner.thirdPartyStripeSubscriptionId,
		})
		.from(videos)
		.leftJoin(organizations, eq(organizations.id, videos.orgId))
		.leftJoin(
			organizationOwner,
			eq(organizationOwner.id, organizations.ownerId),
		)
		.where(
			and(
				eq(videos.ownerId, userId),
				gte(videos.createdAt, Video.SHAREABLE_LINK_LIMIT_ENFORCED_FROM),
			),
		)
		.orderBy(asc(videos.createdAt), asc(videos.id))
		.limit(MAX_VIDEOS_COUNTED + 1);

	if (rows.length > MAX_VIDEOS_COUNTED) return null;

	return videosLockedOnFreePlan(
		rows.map((row) => {
			const measured = Number(row.measured);
			return {
				id: row.id,
				ownerId: row.ownerId,
				createdAt: row.createdAt,
				isScreenshot: row.isScreenshot,
				isNote: row.isNote,
				imported: Number(row.imported) > 0,
				source: row.source,
				metadata:
					row.stoppedAtFreeLimit === "true"
						? { desktopClient: { stopsAtFreeLimit: true } }
						: null,
				seconds:
					row.measured !== null && Number.isFinite(measured)
						? measured
						: row.duration,
				organizationOwnerIsPro:
					row.organizationOwnerId !== null &&
					row.organizationOwnerId !== userId &&
					hasProPlan({
						stripeSubscriptionStatus: row.organizationOwnerStatus,
						thirdPartyStripeSubscriptionId: row.organizationOwnerThirdParty,
					}),
			};
		}),
	);
}
