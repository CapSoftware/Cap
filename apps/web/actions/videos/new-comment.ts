"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { nanoId } from "@cap/database/helpers";
import { videos } from "@cap/database/schema";
import { provideOptionalAuth, VideosPolicy } from "@cap/web-backend";
import type { ImageUpload } from "@cap/web-domain";
import { Comment, Policy, type Video } from "@cap/web-domain";
import { eq, sql } from "drizzle-orm";
import { Effect, Exit } from "effect";
import { revalidatePath } from "next/cache";
import { REACTIONS } from "@/app/s/[videoId]/_components/toolbar-reactions";
import { playbackGeneration } from "@/lib/comment-generation";
import {
	COMMENT_RATE_LIMITED_MESSAGE,
	isCommentRateLimited,
} from "@/lib/comment-rate-limit";
import { isReplyParentOnVideo } from "@/lib/comment-reply-parent";
import { insertVideoComment } from "@/lib/insert-video-comment";
import { createNotification } from "@/lib/Notification";
import * as EffectRuntime from "@/lib/server";
import { isVideoFeedbackDisabled } from "@/lib/video-feedback-rules";

export async function newComment(data: {
	content: string;
	videoId: Video.VideoId;
	type: "text" | "emoji";
	authorImage: ImageUpload.ImageUrl | null;
	parentCommentId: Comment.CommentId;
	timestamp: number | null;
}) {
	const user = await getCurrentUser();

	if (!user) {
		throw new Error("User not authenticated");
	}

	const content = data.content;
	const videoId = data.videoId;
	const type = data.type;
	const parentCommentId = data.parentCommentId;
	const timestamp = data.timestamp;
	const conditionalType = parentCommentId
		? "reply"
		: type === "emoji"
			? "reaction"
			: "comment";

	if (!content || !videoId) {
		throw new Error("Content and videoId are required");
	}

	if (
		(type !== "text" && type !== "emoji") ||
		(type === "emoji" &&
			!REACTIONS.some((reaction) => reaction.emoji === content))
	) {
		throw new Error("Invalid comment");
	}

	if (await isCommentRateLimited(user.id)) {
		throw new Error(COMMENT_RATE_LIMITED_MESSAGE);
	}

	// Authentication alone isn't authorization: without this, any logged-in user could
	// comment on someone else's private video by guessing its id.
	//
	// This also fetches the video row (rather than gating a no-op) because
	// canView returns true for a nonexistent videoId by design, so a bogus id
	// would otherwise reach the insert below.
	const accessExit = await Effect.gen(function* () {
		const videosPolicy = yield* VideosPolicy;
		return yield* Effect.promise(() =>
			db()
				.select({
					id: videos.id,
					source: videos.source,
					generation:
						timestamp == null ? sql<null>`null` : playbackGeneration(videoId),
				})
				.from(videos)
				.where(eq(videos.id, videoId))
				.limit(1),
		).pipe(Policy.withPublicPolicy(videosPolicy.canView(videoId)));
	}).pipe(provideOptionalAuth, EffectRuntime.runPromiseExit);

	if (Exit.isFailure(accessExit)) {
		console.error("Video access check failed:", accessExit);
		throw new Error("Video not found");
	}

	if (accessExit.value.length === 0) {
		throw new Error("Video not found");
	}

	if (
		await isVideoFeedbackDisabled(
			videoId,
			conditionalType === "reaction" ? "disableReactions" : "disableComments",
		)
	)
		throw new Error("Feedback is disabled on this video");

	if (
		parentCommentId &&
		!(await isReplyParentOnVideo(parentCommentId, videoId))
	)
		throw new Error("Comment not found");

	const id = Comment.CommentId.make(nanoId());

	const newComment = {
		id: id,
		authorId: user.id,
		type: type,
		content: content,
		videoId: videoId,
		timestamp: timestamp ?? null,
		parentCommentId: parentCommentId,
		mediaKey: null,
		mediaDuration: null,
		mediaMeta: null,
		createdAt: new Date(),
		updatedAt: new Date(),
	};

	await insertVideoComment(newComment, {
		source: accessExit.value[0]?.source,
		generation: accessExit.value[0]?.generation ?? null,
	});

	try {
		await createNotification({
			type: conditionalType,
			videoId,
			authorId: user.id,
			comment: { id, content },
			parentCommentId,
		});
	} catch (error) {
		console.error("Failed to create notification:", error);
	}

	// Add author name to the returned data
	const commentWithAuthor = {
		...newComment,
		authorName: user.name,
		authorImage: data.authorImage,
		sending: false,
	};

	revalidatePath(`/s/${videoId}`);

	return commentWithAuthor;
}
