"use client";

import type { Comment } from "@cap/web-domain";
import {
	createContext,
	type ReactNode,
	useCallback,
	useContext,
	useMemo,
	useRef,
	useState,
} from "react";

type TimelineDraft = { t: number; content: string };

type Editor =
	| { kind: "comment" }
	| { kind: "reply"; id: Comment.CommentId }
	| null;

function useEditorState() {
	const [editor, setEditor] = useState<Editor>(null);
	const [launcher, setLauncher] = useState<{ open: () => void } | null>(null);
	const replies = useRef(new Map<string, string>());
	const timelineDraft = useRef<TimelineDraft | null>(null);
	const [failedTimelineDraft, setFailedTimelineDraft] =
		useState<TimelineDraft | null>(null);
	const [pendingReplies, setPendingReplies] = useState(() => new Set<string>());
	const setReplyPending = useCallback((id: string, pending: boolean) => {
		setPendingReplies((current) => {
			const next = new Set(current);
			if (pending) next.add(id);
			else next.delete(id);
			return next;
		});
	}, []);
	return useMemo(
		() => ({
			editor,
			setEditor,
			launcher,
			setLauncher,
			replies,
			timelineDraft,
			failedTimelineDraft,
			setFailedTimelineDraft,
			pendingReplies,
			setReplyPending,
		}),
		[editor, launcher, failedTimelineDraft, pendingReplies, setReplyPending],
	);
}

function useDraftState() {
	const [content, setContent] = useState("");
	const [posting, setPosting] = useState(false);
	return useMemo(
		() => ({ content, setContent, posting, setPosting }),
		[content, posting],
	);
}

const EditorContext = createContext<ReturnType<typeof useEditorState> | null>(
	null,
);
const DraftContext = createContext<ReturnType<typeof useDraftState> | null>(
	null,
);

export function CommentDraftProvider({ children }: { children: ReactNode }) {
	const editor = useEditorState();
	const draft = useDraftState();
	return (
		<EditorContext.Provider value={editor}>
			<DraftContext.Provider value={draft}>{children}</DraftContext.Provider>
		</EditorContext.Provider>
	);
}

export const useCommentEditor = () => useContext(EditorContext);

export function useCommentDraft() {
	const shared = useContext(DraftContext);
	const local = useDraftState();
	return shared ?? local;
}
