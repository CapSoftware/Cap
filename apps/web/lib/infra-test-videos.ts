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

export type TestVideoAllowance =
	| { allowed: true; ownerId: User.UserId }
	| ({ allowed: false } & ReturnType<typeof testVideoLimitRefusal>);

export async function testVideoAllowance(
	appId: string,
	now: Date = new Date(),
): Promise<TestVideoAllowance> {
	const ownerId = await appOwnerId(appId);
	if (!ownerId) {
		return { allowed: false, ...testVideoLimitRefusal(null, now) };
	}
	const recent = await recentTestVideos(ownerId, now);
	if (recent.count >= INFRA_TEST_VIDEOS_PER_DAY) {
		return { allowed: false, ...testVideoLimitRefusal(recent.oldest, now) };
	}
	return { allowed: true, ownerId };
}

// Checked again once the row is written. Two requests that both passed the
// first check can then both be over, and both are refused, so the limit holds
// without a lock.
export async function testVideoStillAllowed(ownerId: User.UserId, now: Date) {
	const recent = await recentTestVideos(ownerId, now);
	return recent.count <= INFRA_TEST_VIDEOS_PER_DAY
		? null
		: testVideoLimitRefusal(recent.oldest, now);
}
