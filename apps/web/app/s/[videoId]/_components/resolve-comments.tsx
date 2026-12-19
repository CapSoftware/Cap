import { type ReactNode, use, useMemo } from "react";

export function ResolveComments<T>({
	comments,
	render,
}: {
	comments: MaybePromise<T>;
	render: (comments: T) => ReactNode;
}) {
	if (comments instanceof Promise) {
		return <PromiseComments comments={comments} render={render} />;
	}
	return render(comments);
}

function PromiseComments<T>({
	comments,
	render,
}: {
	comments: Promise<T>;
	render: (comments: T) => ReactNode;
}) {
	return render(use(comments));
}

export function mergeVisibleComments<T extends { id: unknown }>(
	initialComments: readonly T[],
	addedComments: readonly T[],
	deletedCommentIds: readonly unknown[],
): T[] {
	const merged = new Map<unknown, T>();
	for (const comment of initialComments) merged.set(comment.id, comment);
	for (const comment of addedComments) {
		merged.delete(comment.id);
		merged.set(comment.id, comment);
	}
	if (deletedCommentIds.length === 0) return [...merged.values()];
	const deleted = new Set(deletedCommentIds);
	return [...merged.values()].filter((comment) => !deleted.has(comment.id));
}

export type CommentEdits<T extends { id: unknown }> = {
	added: T[];
	deleted: T["id"][];
};

/**
 * Applies a list update (value or updater) to the viewer's edits on top of the
 * server comments. Run it inside a functional setState so overlapping updates,
 * like two deletes awaiting the server, each see the latest list.
 */
export function applyCommentsUpdate<T extends { id: unknown }>(
	initialComments: readonly T[],
	edits: CommentEdits<T>,
	update: T[] | ((current: T[]) => T[]),
): CommentEdits<T> {
	const current = mergeVisibleComments(
		initialComments,
		edits.added,
		edits.deleted,
	);
	const next = typeof update === "function" ? update(current) : update;
	const initialIds = new Set(initialComments.map((comment) => comment.id));
	const nextIds = new Set(next.map((comment) => comment.id));
	return {
		added: next.filter((comment) => !initialIds.has(comment.id)),
		deleted: initialComments.flatMap((comment) =>
			nextIds.has(comment.id) ? [] : [comment.id],
		),
	};
}

export function MergedComments<T extends { id: unknown }>({
	comments,
	addedComments,
	deletedCommentIds,
	render,
}: {
	comments: MaybePromise<T[]>;
	addedComments: readonly T[];
	deletedCommentIds: readonly unknown[];
	render: (comments: T[]) => ReactNode;
}) {
	return (
		<ResolveComments
			comments={comments}
			render={(initialComments) => (
				<MergeComments
					initialComments={initialComments}
					addedComments={addedComments}
					deletedCommentIds={deletedCommentIds}
					render={render}
				/>
			)}
		/>
	);
}

function MergeComments<T extends { id: unknown }>({
	initialComments,
	addedComments,
	deletedCommentIds,
	render,
}: {
	initialComments: readonly T[];
	addedComments: readonly T[];
	deletedCommentIds: readonly unknown[];
	render: (comments: T[]) => ReactNode;
}) {
	const merged = useMemo(
		() =>
			mergeVisibleComments(initialComments, addedComments, deletedCommentIds),
		[initialComments, addedComments, deletedCommentIds],
	);
	return render(merged);
}
