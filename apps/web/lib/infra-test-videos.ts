import { db } from "@cap/database";
import { developerApps, developerVideos } from "@cap/database/schema";
import type { User } from "@cap/web-domain";
import { and, eq, gt, sql } from "drizzle-orm";
import { apiErrorBody } from "@/lib/api-errors";
import {
	INFRA_TEST_VIDEO_WINDOW_MS,
	INFRA_TEST_VIDEOS_PER_DAY,
	TEST_VIDEO_LIMIT_CODE,
	TEST_VIDEO_LIMIT_MESSAGE,
} from "@/lib/infra-test-mode";

type Reader = Pick<ReturnType<typeof db>, "select">;

// Counted per owner across every app they ever made, deleted ones included,
// and over every test video created in the window, deleted ones included, so
// neither a new app nor a delete frees a place early.
export async function recentTestVideos(
	ownerId: User.UserId,
	now: Date,
	executor: Reader = db(),
) {
	const [row] = await executor
		.select({
			count: sql<number>`COUNT(*)`.mapWith(Number),
			oldest: sql<Date | string | null>`MIN(${developerVideos.createdAt})`,
		})
		.from(developerVideos)
		.innerJoin(developerApps, eq(developerApps.id, developerVideos.appId))
		.where(
			and(
				eq(developerApps.ownerId, ownerId),
				eq(developerVideos.test, true),
				gt(
					developerVideos.createdAt,
					new Date(now.getTime() - INFRA_TEST_VIDEO_WINDOW_MS),
				),
			),
		);
	const oldest = row?.oldest ? new Date(row.oldest) : null;
	return {
		count: row?.count ?? 0,
		oldest: oldest && !Number.isNaN(oldest.getTime()) ? oldest : null,
	};
}

export async function appOwnerId(appId: string, executor: Reader = db()) {
	const [app] = await executor
		.select({ ownerId: developerApps.ownerId })
		.from(developerApps)
		.where(eq(developerApps.id, appId))
		.limit(1);
	return app?.ownerId ?? null;
}

export function testVideoLimitRefusal(oldest: Date | null, now: Date) {
	const retryAfterSeconds = oldest
		? Math.max(
				1,
				Math.ceil(
					(oldest.getTime() + INFRA_TEST_VIDEO_WINDOW_MS - now.getTime()) /
						1000,
				),
			)
		: 60;
	return {
		status: 429 as const,
		body: apiErrorBody(
			TEST_VIDEO_LIMIT_CODE,
			TEST_VIDEO_LIMIT_MESSAGE,
			"Retry after the Retry-After seconds, or create the video with a live key once the app has credit.",
		),
		headers: { "Retry-After": String(retryAfterSeconds) },
	};
}

// Every test video an owner creates is counted and written under a lock on
// the owner's apps, so parallel requests cannot pass the daily limit and a
// row is never removed after a retry could have read it.
export async function insertTestDeveloperVideo(
	appId: string,
	values: typeof developerVideos.$inferInsert,
	now: Date = new Date(),
) {
	const ownerId = await appOwnerId(appId);
	if (!ownerId) return testVideoLimitRefusal(null, now);
	return db().transaction(async (tx) => {
		await tx
			.select({ id: developerApps.id })
			.from(developerApps)
			.where(eq(developerApps.ownerId, ownerId))
			.for("update");
		const [existing] = await tx
			.select({ id: developerVideos.id })
			.from(developerVideos)
			.where(eq(developerVideos.id, values.id))
			.limit(1);
		if (existing) return null;
		const recent = await recentTestVideos(ownerId, now, tx);
		if (recent.count >= INFRA_TEST_VIDEOS_PER_DAY) {
			return testVideoLimitRefusal(recent.oldest, now);
		}
		await tx.insert(developerVideos).values(values);
		return null;
	});
}
