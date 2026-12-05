import "server-only";

import { db } from "@cap/database";
import { importedVideos, organizations, videos } from "@cap/database/schema";
import { type User, Video } from "@cap/web-domain";
import { and, asc, eq, gte, sql } from "drizzle-orm";
import {
	desktopLimitAppliesTo,
	exceedsFreePlanMeasuredDuration,
	FREE_PLAN_MEASURED_DURATION_ENFORCED_FROM,
} from "@/lib/free-plan-duration";

const MAX_VIDEOS_COUNTED = 5000;

export type FreePlanImpactVideo = {
	id: string;
	ownerId: string;
	createdAt: Date;
	isScreenshot: boolean;
	imported: boolean;
	source: { type: string; outputKey?: string };
	seconds: number | null;
	organizationOwnerId: string | null;
};

const monthKey = (date: Date) =>
	`${date.getUTCFullYear()}-${date.getUTCMonth()}`;

// Mirrors isVideoOverShareableLinkLimit and isVideoOverFreePlanDuration for
// an owner who is no longer Pro. Rows must be ordered by createdAt then id.
// A video in another owner's organization only counts toward the length
// limit when that organization is the owner's own, since a Pro organization
// owner lifts it.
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
			video.createdAt >= FREE_PLAN_MEASURED_DURATION_ENFORCED_FROM &&
			video.organizationOwnerId === video.ownerId &&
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
			source: videos.source,
			duration: videos.duration,
			measured: sql<
				number | string | null
			>`JSON_EXTRACT(${videos.metadata}, '$.freePlanMeasure.seconds')`,
			imported: sql<number>`EXISTS (SELECT 1 FROM ${importedVideos} WHERE ${importedVideos.id} = ${videos.id})`,
			organizationOwnerId: organizations.ownerId,
		})
		.from(videos)
		.leftJoin(organizations, eq(organizations.id, videos.orgId))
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
				imported: Number(row.imported) > 0,
				source: row.source,
				seconds:
					row.measured !== null && Number.isFinite(measured)
						? measured
						: row.duration,
				organizationOwnerId: row.organizationOwnerId,
			};
		}),
	);
}
