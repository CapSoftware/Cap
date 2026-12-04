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
