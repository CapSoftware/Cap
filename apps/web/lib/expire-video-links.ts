import { db } from "@cap/database";
import { videoProcessingJobs, videos } from "@cap/database/schema";
import { Videos } from "@cap/web-backend";
import type { Video } from "@cap/web-domain";
import { and, asc, eq, isNotNull, isNull, lte, ne, or, sql } from "drizzle-orm";
import { Effect } from "effect";
import { linkAccessSettingsPatch } from "@/lib/link-access";
import { isLinkExpiryAction, type LinkExpiryAction } from "@/lib/link-expiry";
import * as EffectRuntime from "@/lib/server";

export const DEFAULT_EXPIRE_VIDEO_LINKS_BATCH = 50;
export const DEFAULT_EXPIRE_VIDEO_LINKS_BUDGET_MS = 45_000;

export interface DueExpiringVideo {
	id: Video.VideoId;
	linkExpiryAction: LinkExpiryAction | null;
}

export interface ExpireVideoLinksDeps {
	listDueVideos: (
		now: Date,
		limit: number,
	) => Promise<ReadonlyArray<DueExpiringVideo>>;
	applyPrivate: (id: Video.VideoId, now: Date) => Promise<boolean>;
	applyArchive: (id: Video.VideoId, now: Date) => Promise<boolean>;
	applyDelete: (id: Video.VideoId, now: Date) => Promise<boolean>;
	clearUnknownAction: (id: Video.VideoId, now: Date) => Promise<void>;
	onError?: (videoId: Video.VideoId, error: unknown) => void;
	clock?: () => number;
}

export interface ExpireVideoLinksResult {
	madePrivate: number;
	archived: number;
	deleted: number;
	skipped: number;
	failed: number;
}

function affectedRows(result: unknown): number {
	const header = Array.isArray(result) ? result[0] : result;
	return (header as { affectedRows?: number } | undefined)?.affectedRows ?? 0;
}

const defaultDeps: ExpireVideoLinksDeps = {
	// Run pure-DB expirations (private/archive) ahead of storage-deleting ones,
	// and skip deletes backed off in `videoProcessingJobs`, so broken custom
	// buckets can never poison-pill or starve healthy users' expiring links.
	listDueVideos: async (now, limit) => {
		const nonDeleteDue = await db()
			.select({
				id: videos.id,
				linkExpiryAction: videos.linkExpiryAction,
			})
			.from(videos)
			.where(
				and(
					isNotNull(videos.linkExpiresAt),
					lte(videos.linkExpiresAt, now),
					or(
						isNull(videos.linkExpiryAction),
						ne(videos.linkExpiryAction, "delete"),
					),
				),
			)
			.orderBy(asc(videos.linkExpiresAt))
			.limit(limit);

		const remaining = limit - nonDeleteDue.length;
		if (remaining <= 0) return nonDeleteDue;

		const deleteDue = await db()
			.select({
				id: videos.id,
				linkExpiryAction: videos.linkExpiryAction,
			})
			.from(videos)
			.leftJoin(videoProcessingJobs, eq(videos.id, videoProcessingJobs.videoId))
			.where(
				and(
					isNotNull(videos.linkExpiresAt),
					lte(videos.linkExpiresAt, now),
					eq(videos.linkExpiryAction, "delete"),
					or(
						isNull(videoProcessingJobs.videoId),
						ne(videoProcessingJobs.errorCode, "video-deleting"),
						isNull(videoProcessingJobs.nextRetryAt),
						lte(videoProcessingJobs.nextRetryAt, now),
					),
				),
			)
			.orderBy(asc(videos.linkExpiresAt))
			.limit(remaining);

		return [...nonDeleteDue, ...deleteDue];
	},

	applyPrivate: async (id, now) => {
		const result = await db()
			.update(videos)
			.set({
				public: false,
				settings: linkAccessSettingsPatch(null),
				linkExpiresAt: null,
				linkExpiryAction: null,
				linkExpiredAt: now,
				updatedAt: sql`${videos.updatedAt}`,
			})
			.where(
				and(
					eq(videos.id, id),
					isNotNull(videos.linkExpiresAt),
					lte(videos.linkExpiresAt, now),
					eq(videos.linkExpiryAction, "private"),
				),
			);
		return affectedRows(result) > 0;
	},

	applyArchive: async (id, now) => {
		const result = await db()
			.update(videos)
			.set({
				public: false,
				settings: linkAccessSettingsPatch(null),
				archivedAt: sql`COALESCE(${videos.archivedAt}, ${now})`,
				linkExpiresAt: null,
				linkExpiryAction: null,
				linkExpiredAt: now,
				updatedAt: sql`${videos.updatedAt}`,
			})
			.where(
				and(
					eq(videos.id, id),
					isNotNull(videos.linkExpiresAt),
					lte(videos.linkExpiresAt, now),
					eq(videos.linkExpiryAction, "archive"),
				),
			);
		return affectedRows(result) > 0;
	},

	applyDelete: (id, now) =>
		EffectRuntime.runPromise(
			Effect.flatMap(Videos, (service) => service.deleteExpiredById(id, now)),
		),

	clearUnknownAction: async (id, now) => {
		await db()
			.update(videos)
			.set({
				linkExpiresAt: null,
				linkExpiryAction: null,
				updatedAt: sql`${videos.updatedAt}`,
			})
			.where(
				and(
					eq(videos.id, id),
					isNotNull(videos.linkExpiresAt),
					lte(videos.linkExpiresAt, now),
				),
			);
	},

	onError: (videoId, error) => {
		console.error(
			`[expire-video-links] Failed to expire video ${videoId}:`,
			error,
		);
	},
};

export async function expireDueVideoLinks(options?: {
	now?: Date;
	limit?: number;
	budgetMs?: number;
	deps?: ExpireVideoLinksDeps;
}): Promise<ExpireVideoLinksResult> {
	const now = options?.now ?? new Date();
	const limit = options?.limit ?? DEFAULT_EXPIRE_VIDEO_LINKS_BATCH;
	const budgetMs = options?.budgetMs ?? DEFAULT_EXPIRE_VIDEO_LINKS_BUDGET_MS;
	const deps = options?.deps ?? defaultDeps;
	const clock = deps.clock ?? Date.now;
	const startedAt = clock();

	const dueVideos = await deps.listDueVideos(now, limit);
	const orderedDueVideos = [
		...dueVideos.filter((video) => video.linkExpiryAction !== "delete"),
		...dueVideos.filter((video) => video.linkExpiryAction === "delete"),
	];
	const counts: ExpireVideoLinksResult = {
		madePrivate: 0,
		archived: 0,
		deleted: 0,
		skipped: 0,
		failed: 0,
	};

	for (const video of orderedDueVideos) {
		if (budgetMs > 0 && clock() - startedAt >= budgetMs) {
			break;
		}
		try {
			if (!isLinkExpiryAction(video.linkExpiryAction)) {
				await deps.clearUnknownAction(video.id, now);
				counts.skipped++;
				continue;
			}

			if (video.linkExpiryAction === "private") {
				const applied = await deps.applyPrivate(video.id, now);
				if (applied) counts.madePrivate++;
				else counts.skipped++;
			} else if (video.linkExpiryAction === "archive") {
				const applied = await deps.applyArchive(video.id, now);
				if (applied) counts.archived++;
				else counts.skipped++;
			} else {
				const deleted = await deps.applyDelete(video.id, now);
				if (deleted) counts.deleted++;
				else counts.skipped++;
			}
		} catch (error) {
			counts.failed++;
			deps.onError?.(video.id, error);
		}
	}

	return counts;
}
