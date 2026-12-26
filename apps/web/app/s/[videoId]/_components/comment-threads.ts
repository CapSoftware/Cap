import type { Comment } from "@cap/web-domain";
import type { CommentType } from "../Share";

type ThreadedComment = Pick<CommentType, "id" | "parentCommentId">;

export function findTopComment<T extends ThreadedComment>(
	comments: Map<Comment.CommentId, T>,
	comment: T,
): T | undefined {
	const seen = new Set<T>();
	let current: T | undefined = comment;
	while (current?.parentCommentId) {
		if (seen.has(current)) return undefined;
		seen.add(current);
		current = comments.get(current.parentCommentId);
	}
	return current;
}

export function groupRepliesByRoot(comments: CommentType[]) {
	const byId = new Map(comments.map((comment) => [comment.id, comment]));
	const repliesByRoot = new Map<Comment.CommentId, CommentType[]>();
	for (const comment of comments) {
		const root = findTopComment(byId, comment);
		if (!root || root === comment) continue;
		const replies = repliesByRoot.get(root.id);
		if (replies) replies.push(comment);
		else repliesByRoot.set(root.id, [comment]);
	}
	return repliesByRoot;
}

export function bringThreadToTop<T extends ThreadedComment>(
	comments: T[],
	linkedIds: Comment.CommentId[],
): T[] {
	const byId = new Map(comments.map((comment) => [comment.id, comment]));
	const linkedId = linkedIds.find((id) => byId.has(id));
	const linked = linkedId && byId.get(linkedId);
	const top = linked && findTopComment(byId, linked);
	if (!top) return comments;
	return [top, ...comments.filter((comment) => comment !== top)];
}
