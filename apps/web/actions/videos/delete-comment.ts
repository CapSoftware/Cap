"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import {
	comments,
	mediaProcessingBudgets,
	notifications,
	videos,
} from "@cap/database/schema";
import { Storage, VideosRepo } from "@cap/web-backend";
import type { Comment, Video } from "@cap/web-domain";
import { and, eq, inArray, sql } from "drizzle-orm";
import { Effect, Option } from "effect";
import { revalidatePath } from "next/cache";
import { COMMENT_MEDIA_RESERVATION_WINDOW_MS } from "@/lib/comment-media-quota";
import * as EffectRuntime from "@/lib/server";

export async function deleteComment({
	commentId,
	parentId,
	videoId,
}: {
	commentId: Comment.CommentId;
	parentId: Comment.CommentId | null;
	videoId: Video.VideoId;
}) {
	const user = await getCurrentUser();

	if (!user) {
		throw new Error("User not authenticated");
	}

	if (!commentId || !videoId) {
		throw new Error("Comment ID and video ID are required");
	}

	try {
		let deletedMedia: {
			videoId: Video.VideoId;
			mediaKey: string;
			thumbnailKey: string | null;
		} | null = null;

		await db().transaction(async (tx) => {
			// First, verify the comment exists and belongs to the current user
			const [existingComment] = await tx
				.select({
					id: comments.id,
					videoId: comments.videoId,
					mediaKey: comments.mediaKey,
					mediaMeta: comments.mediaMeta,
				})
				.from(comments)
				.where(and(eq(comments.id, commentId), eq(comments.authorId, user.id)))
				.limit(1);

			if (!existingComment) {
				throw new Error(
					"Comment not found or you don't have permission to delete it",
				);
			}

			if (existingComment.mediaKey) {
				// Uploads saved before single-use tokens were introduced have no consumption marker.
				await tx
					.select({ id: videos.id })
					.from(videos)
					.where(eq(videos.id, existingComment.videoId))
					.for("share");
				const id = `discarded-comment:${existingComment.videoId}:${existingComment.id}`;
				const expiresAt = new Date(
					Date.now() + COMMENT_MEDIA_RESERVATION_WINDOW_MS,
				);
				await tx
					.insert(mediaProcessingBudgets)
					.values({ id, expiresAt, limitBytes: 0 })
					.onDuplicateKeyUpdate({ set: { expiresAt } });

				deletedMedia = {
					// The comment's own videoId, not the client-supplied one, decides
					// which bucket the objects are deleted from.
					videoId: existingComment.videoId,
					mediaKey: existingComment.mediaKey,
					thumbnailKey: existingComment.mediaMeta?.thumbnailKey ?? null,
				};
			}

			await tx
				.delete(comments)
				.where(and(eq(comments.id, commentId), eq(comments.authorId, user.id)));

			// Delete related notifications
			if (parentId) {
				await tx
					.delete(notifications)
					.where(
						and(
							eq(notifications.type, "reply"),
							sql`JSON_EXTRACT(${notifications.data}, '$.comment.id') = ${commentId}`,
						),
					);
			} else {
				await tx
					.delete(notifications)
					.where(
						and(
							inArray(notifications.type, ["comment", "reaction"]),
							sql`JSON_EXTRACT(${notifications.data}, '$.comment.id') = ${commentId}`,
						),
					);

				await tx
					.delete(notifications)
					.where(
						and(
							eq(notifications.type, "reply"),
							sql`JSON_EXTRACT(${notifications.data}, '$.parentCommentId') = ${commentId}`,
						),
					);
			}
		});

		if (deletedMedia) {
			const { videoId: mediaVideoId, mediaKey, thumbnailKey } = deletedMedia;
			await Effect.gen(function* () {
				const repo = yield* VideosRepo;
				const maybeVideo = yield* repo.getById(mediaVideoId);
				if (Option.isNone(maybeVideo)) return;
				const [bucket] = yield* Storage.getAccessForVideo(maybeVideo.value[0]);
				yield* bucket.deleteObjects([
					{ Key: mediaKey },
					...(thumbnailKey ? [{ Key: thumbnailKey }] : []),
				]);
			}).pipe(
				// catchAllCause, not catchAll: a defect (missing credential, storage
				// layer panic) must not fail the action either — the row is gone.
				Effect.catchAllCause((cause) =>
					Effect.logError("Failed to delete comment media objects", cause),
				),
				EffectRuntime.runPromise,
			);
		}

		revalidatePath(`/s/${videoId}`);
		return { success: true };
	} catch (error) {
		console.error("Error deleting comment:", error);
		throw error;
	}
}
