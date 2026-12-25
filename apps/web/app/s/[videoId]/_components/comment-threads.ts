import type { Comment } from "@cap/web-domain";
import type { CommentType } from "../Share";

export function groupRepliesByRoot(comments: CommentType[]) {
	const byId = new Map(comments.map((comment) => [comment.id, comment]));
	const repliesByRoot = new Map<Comment.CommentId, CommentType[]>();
	for (const comment of comments) {
		let root: CommentType | undefined = comment;
		while (root?.parentCommentId) root = byId.get(root.parentCommentId);
		if (!root || root === comment) continue;
		const replies = repliesByRoot.get(root.id);
		if (replies) replies.push(comment);
		else repliesByRoot.set(root.id, [comment]);
	}
	return repliesByRoot;
}
