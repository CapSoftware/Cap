import { db } from "@cap/database";
import {
	mediaProcessingBudgets as budgets,
	comments,
} from "@cap/database/schema";
import { Storage, VideosRepo } from "@cap/web-backend";
import { Comment, Video } from "@cap/web-domain";
import { and, asc, eq, like, lt } from "drizzle-orm";
import { Effect, Option } from "effect";
import { runPromise } from "@/lib/server";

async function removeRetiredUpload(id: string) {
	const [, recording, comment, extra] = id.split(":");
	if (!recording || !comment || extra !== undefined)
		throw new Error("Invalid comment retirement");
	const videoId = Video.VideoId.make(recording);
	const [saved] = await db()
		.select({ id: comments.id })
		.from(comments)
		.where(eq(comments.id, Comment.CommentId.make(comment)))
		.limit(1);
	if (saved) return;

	await runPromise(
		Effect.gen(function* () {
			const repo = yield* VideosRepo;
			const video = yield* repo.getById(videoId);
			if (Option.isNone(video)) return;
			const [record] = video.value;
			const [bucket] = yield* Storage.getAccessForVideo(record);
			const prefix = `${record.ownerId}/${record.id}/comments/${comment}/`;
			const page = yield* bucket.listObjects({ prefix, maxKeys: 10 });
			for (const { Key } of page.Contents ?? []) {
				if (Key?.startsWith(prefix)) yield* bucket.deleteObject(Key);
			}
			if (page.IsTruncated)
				return yield* Effect.fail(new Error("More comment objects remain"));
		}),
	);
}

export async function cleanupRetiredCommentUploads(now = new Date()) {
	const expired = await db()
		.select({ id: budgets.id })
		.from(budgets)
		.where(
			and(like(budgets.id, "discarded-comment:%"), lt(budgets.expiresAt, now)),
		)
		.orderBy(asc(budgets.expiresAt))
		.limit(25);
	for (const { id } of expired) {
		const pending = and(eq(budgets.id, id), lt(budgets.expiresAt, now));
		try {
			await removeRetiredUpload(id);
			await db().delete(budgets).where(pending);
		} catch (error) {
			console.error("Retired comment cleanup failed", error);
			await db()
				.update(budgets)
				.set({ expiresAt: new Date(now.getTime() + 60 * 60 * 1000) })
				.where(pending);
		}
	}
}
