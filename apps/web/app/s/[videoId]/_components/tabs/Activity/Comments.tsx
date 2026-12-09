// type-only on purpose: a value import of @cap/web-domain drags the whole
// effect runtime (~250 KB gz) into the share page's entry chunk. The branded
// ids carry no constraints, so plain casts replace `.make()` losslessly.
import type { Comment, User, Video } from "@cap/web-domain";
import { ChevronRight, MessageCircle } from "lucide-react";
import { useSearchParams } from "next/navigation";
import type React from "react";
import {
	forwardRef,
	type PropsWithChildren,
	type Ref,
	startTransition,
	useCallback,
	useEffect,
	useImperativeHandle,
	useMemo,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { deleteComment } from "@/actions/videos/delete-comment";
import { newComment } from "@/actions/videos/new-comment";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { AppButton } from "@/components/app-ui/button";
import type { CommentType } from "../../../Share";
import { ActivityComposer } from "./ActivityComposer";
import CommentComponent from "./Comment";
import { useCommentEditor } from "./comment-drafts";
import {
	CommentRateLimitedError,
	isCommentRateLimitedResult,
} from "./comment-errors";
import EmptyState from "./EmptyState";

const EMPTY_REPLIES: CommentType[] = [];

type Segment =
	| { kind: "single"; comment: CommentType }
	| { kind: "run"; key: string; comments: CommentType[] };

const mediaMatches = (query: string, fallback: boolean) =>
	typeof window === "undefined" || typeof window.matchMedia !== "function"
		? fallback
		: window.matchMedia(query).matches;

// Below lg the rail is part of the page, so the page scrolls, not the list.
const railScrolls = () => mediaMatches("(min-width: 1024px)", true);

const prefersReducedMotion = () =>
	mediaMatches("(prefers-reduced-motion: reduce)", false);

// A screenshot has no <video>, so its comments carry no timestamp.
const currentVideoTime = () => {
	const video = document.querySelector("video");
	return video ? video.currentTime : null;
};

const firstName = (name: string | null | undefined) =>
	name?.trim().split(/\s+/)[0] || "Someone";

function describeRun(reactions: CommentType[], viewerId?: string | null) {
	const authors = new Map<string, string>();
	for (const reaction of reactions) {
		if (authors.has(reaction.authorId)) continue;
		authors.set(
			reaction.authorId,
			viewerId && reaction.authorId === viewerId
				? "You"
				: firstName(reaction.authorName),
		);
	}
	const names = [...authors.values()];
	// Your own reaction leads, the way people scan for themselves.
	const you = names.indexOf("You");
	if (you > 0) names.unshift(...names.splice(you, 1));
	if (names.length === 1) return `${names[0]} reacted`;
	if (names.length === 2) return `${names[0]} and ${names[1]} reacted`;
	const others = names.length - 2;
	return `${names[0]}, ${names[1]} and ${others} ${others === 1 ? "other" : "others"} reacted`;
}

function ReactionRun({
	reactions,
	viewerId,
	onExpand,
	buttonRef,
}: {
	reactions: CommentType[];
	viewerId?: string | null;
	onExpand: () => void;
	buttonRef?: Ref<HTMLButtonElement>;
}) {
	const shown = reactions.slice(-6);
	const description = describeRun(reactions, viewerId);
	return (
		<button
			ref={buttonRef}
			type="button"
			onClick={onExpand}
			aria-label={`${description}. Show all ${reactions.length} reactions`}
			className="group/run flex gap-2.5 items-center px-2 -mx-2 w-[calc(100%+1rem)] h-10 text-left rounded-lg transition-colors duration-150 text-caption text-fg-2 hover:bg-app-hover focus-visible:outline-none focus-visible:shadow-app-ring"
		>
			<span aria-hidden className="flex items-center -space-x-1.5 shrink-0">
				{shown.map((reaction) => (
					<span
						key={reaction.id}
						className="flex justify-center items-center rounded-full ring-2 transition-transform duration-200 size-6 bg-app-sunken ring-app-surface ease-snap group-hover/run:-translate-y-0.5 motion-reduce:transform-none"
					>
						<span className="text-sm leading-none font-emoji">
							{reaction.content}
						</span>
					</span>
				))}
			</span>
			<span className="flex-1 min-w-0 truncate">
				<span className="font-medium text-fg-2">{description}</span>
			</span>
			<span className="inline-flex items-center gap-1 tabular-nums shrink-0">
				{reactions.length}
				<ChevronRight aria-hidden className="size-3.5" />
			</span>
		</button>
	);
}

export const Comments = Object.assign(
	forwardRef<
		{ scrollToBottom: () => void },
		{
			setComments: React.Dispatch<React.SetStateAction<CommentType[]>>;
			videoId: Video.VideoId;
			optimisticComments: CommentType[];
			requestedCommentId?: string | null;
			clearRequestedComment?: () => void;
			setOptimisticComments: (newComment: CommentType) => void;
			handleCommentSuccess: (comment: CommentType) => void;
			onSeek?: (time: number) => void;
			setShowAuthOverlay: (v: boolean) => void;
			commentsDisabled: boolean;
			ownerName?: string | null;
			canRecordMedia?: boolean;
		}
	>((props, ref) => {
		const {
			optimisticComments,
			requestedCommentId,
			clearRequestedComment,
			setOptimisticComments,
			setComments,
			handleCommentSuccess,
			onSeek,
			commentsDisabled,
			videoId,
			setShowAuthOverlay,
		} = props;
		const commentParams = useSearchParams().get("comment");
		const replyParams = useSearchParams().get("reply");
		const user = useCurrentUser();

		const composer = useCommentEditor();
		const [localReply, setLocalReply] = useState<Comment.CommentId | null>(
			null,
		);
		const replyingTo = composer
			? composer.editor?.kind === "reply"
				? composer.editor.id
				: null
			: localReply;
		const setEditor = composer?.setEditor;
		const setReplyingTo = useCallback(
			(id: Comment.CommentId | null) => {
				if (setEditor) setEditor(id ? { kind: "reply", id } : null);
				else setLocalReply(id);
			},
			[setEditor],
		);
		const [scrollTarget, setScrollTarget] = useState<string | null>(null);

		const commentsContainerRef = useRef<HTMLDivElement>(null);
		const listRef = useRef<HTMLUListElement>(null);
		const deepLinkHandled = useRef(false);
		useEffect(() => {
			if (!requestedCommentId) return;
			deepLinkHandled.current = true;
			setScrollTarget(requestedCommentId);
			clearRequestedComment?.();
		}, [requestedCommentId, clearRequestedComment]);
		const targetMounted = Boolean(
			scrollTarget &&
				optimisticComments.some((comment) => comment.id === scrollTarget),
		);
		useEffect(() => {
			if (!scrollTarget || !targetMounted) return;
			const target = document.getElementById(`comment-${scrollTarget}`);
			if (!target) return;
			deepLinkHandled.current = true;
			target.scrollIntoView({
				block: "center",
				behavior: prefersReducedMotion() ? "auto" : "smooth",
			});
			setScrollTarget(null);
		}, [scrollTarget, targetMounted]);

		useEffect(() => {
			const linked = commentParams ?? replyParams;
			if (linked) {
				// The linked comment renders in thread order; bring it to the
				// middle once, where its highlight plays.
				if (deepLinkHandled.current) return;
				const frame = requestAnimationFrame(() => {
					deepLinkHandled.current = true;
					const target = document.getElementById(`comment-${linked}`);
					const container = commentsContainerRef.current;
					if (!target) return;
					if (!container || !railScrolls()) {
						target.scrollIntoView({ block: "center" });
						return;
					}
					// Scroll the rail only, so the page around the player stays put.
					const offset =
						target.getBoundingClientRect().top -
						container.getBoundingClientRect().top;
					container.scrollTop +=
						offset - (container.clientHeight - target.offsetHeight) / 2;
				});
				return () => cancelAnimationFrame(frame);
			}
			const container = commentsContainerRef.current;
			if (container && railScrolls()) {
				container.scrollTop = container.scrollHeight;
			}
		}, [commentParams, replyParams]);

		// On phones the page only moves for a post made from this composer;
		// posts from under the video keep the viewer where they are.
		const scrollToEnd = useCallback((movePage: boolean) => {
			const behavior: ScrollBehavior = prefersReducedMotion()
				? "auto"
				: "smooth";
			if (railScrolls()) {
				const container = commentsContainerRef.current;
				container?.scrollTo({ top: container.scrollHeight, behavior });
				return;
			}
			if (!movePage) return;
			listRef.current?.lastElementChild?.scrollIntoView({
				block: "center",
				behavior,
			});
		}, []);
		const scrollToBottom = useCallback(() => scrollToEnd(false), [scrollToEnd]);

		const [announcement, setAnnouncement] = useState("");
		const announceTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
		const announce = useCallback((message: string) => {
			setAnnouncement(message);
			if (announceTimer.current) clearTimeout(announceTimer.current);
			announceTimer.current = setTimeout(() => setAnnouncement(""), 4000);
		}, []);
		useEffect(
			() => () => {
				if (announceTimer.current) clearTimeout(announceTimer.current);
			},
			[],
		);

		useImperativeHandle(ref, () => ({ scrollToBottom }), [scrollToBottom]);

		const { rootComments, repliesByRoot } = useMemo(() => {
			const byId = new Map(
				optimisticComments.map((comment) => [comment.id, comment]),
			);
			const rootComments = optimisticComments.filter(
				(comment) => !comment.parentCommentId,
			);
			const rootIds = new Set(rootComments.map((comment) => comment.id));
			const repliesByRoot = new Map<Comment.CommentId, CommentType[]>();
			for (const comment of optimisticComments) {
				const parentId = comment.parentCommentId;
				if (!parentId) continue;
				const rootId = rootIds.has(parentId)
					? parentId
					: byId.get(parentId)?.parentCommentId;
				if (!rootId || !rootIds.has(rootId)) continue;
				const replies = repliesByRoot.get(rootId);
				if (replies) replies.push(comment);
				else repliesByRoot.set(rootId, [comment]);
			}
			return { rootComments, repliesByRoot };
		}, [optimisticComments]);

		const replyRoot =
			replyingTo &&
			rootComments.find(
				(comment) =>
					comment.id === replyingTo ||
					repliesByRoot
						.get(comment.id)
						?.some((reply) => reply.id === replyingTo),
			);
		const [expandedRuns, setExpandedRuns] = useState<Set<string>>(
			() => new Set(),
		);
		// Opening or folding a run swaps the focused control out, so focus
		// follows to its counterpart: the run's "Show less", or the run again.
		const runControls = useRef(new Map<string, HTMLButtonElement>());
		const pendingRunFocus = useRef<string | null>(null);
		const runControlRef = (id: string) => (node: HTMLButtonElement | null) => {
			if (node) runControls.current.set(id, node);
			else runControls.current.delete(id);
		};
		useEffect(() => {
			const target = pendingRunFocus.current;
			if (!target) return;
			pendingRunFocus.current = null;
			runControls.current.get(target)?.focus();
		});
		const expandRun = (key: string) => {
			pendingRunFocus.current = `less:${key}`;
			setExpandedRuns((current) => new Set(current).add(key));
		};
		const foldRun = (key: string) => {
			pendingRunFocus.current = `run:${key}`;
			setExpandedRuns((current) => {
				const next = new Set(current);
				next.delete(key);
				return next;
			});
		};

		// Folding never hides a reaction someone is replying to or linked to.
		const segments = useMemo(() => {
			const pinned = commentParams ?? replyParams;
			const out: Segment[] = [];
			let run: CommentType[] = [];
			const flush = () => {
				if (run.length >= 2) {
					const first = run[0] as CommentType;
					out.push({
						kind: "run",
						key: `run-${first.clientKey ?? first.id}`,
						comments: run,
					});
				} else {
					for (const comment of run) out.push({ kind: "single", comment });
				}
				run = [];
			};
			for (const comment of rootComments) {
				const foldable =
					comment.type === "emoji" &&
					!comment.sending &&
					!repliesByRoot.has(comment.id) &&
					replyingTo !== comment.id &&
					pinned !== comment.id;
				if (foldable) {
					run.push(comment);
					continue;
				}
				flush();
				out.push({ kind: "single", comment });
			}
			flush();
			return out;
		}, [rootComments, repliesByRoot, replyingTo, commentParams, replyParams]);

		const handleNewComment = async (content: string) => {
			if (!user) return;

			const currentTime = currentVideoTime();

			const optimisticComment: CommentType = {
				id: `temp-${Date.now()}` as Comment.CommentId,
				authorId: user.id as User.UserId,
				authorName: user?.name,
				authorImage: user.imageUrl,
				content,
				createdAt: new Date(),
				videoId,
				parentCommentId: "" as Comment.CommentId,
				type: "text",
				timestamp: currentTime,
				updatedAt: new Date(),
				mediaKey: null,
				mediaDuration: null,
				mediaMeta: null,
				sending: true,
			};

			startTransition(() => {
				setOptimisticComments(optimisticComment);
			});
			requestAnimationFrame(() => scrollToEnd(true));

			const data = await newComment({
				content,
				videoId,
				authorImage: user.imageUrl,
				parentCommentId: "" as Comment.CommentId,
				type: "text",
				timestamp: currentTime,
			});
			if (isCommentRateLimitedResult(data)) throw new CommentRateLimitedError();
			handleCommentSuccess(data);
			announce("Comment posted");
		};

		const handleReply = useCallback(
			async (content: string, replyingTo: Comment.CommentId) => {
				if (!user) return;

				const currentTime = currentVideoTime();

				const parentComment = optimisticComments.find(
					(c) => c.id === replyingTo,
				);
				const actualParentId = parentComment?.parentCommentId
					? parentComment.parentCommentId
					: replyingTo;

				const optimisticReply: CommentType = {
					id: `temp-reply-${Date.now()}` as Comment.CommentId,
					authorId: user.id,
					authorName: user.name,
					authorImage: user.imageUrl,
					content,
					createdAt: new Date(),
					videoId,
					parentCommentId: actualParentId,
					type: "text",
					timestamp: currentTime,
					updatedAt: new Date(),
					mediaKey: null,
					mediaDuration: null,
					mediaMeta: null,
					sending: true,
				};

				startTransition(() => {
					setOptimisticComments(optimisticReply);
				});

				const data = await newComment({
					content,
					videoId,
					parentCommentId: actualParentId,
					type: "text",
					timestamp: currentTime,
					authorImage: user.imageUrl,
				});
				if (isCommentRateLimitedResult(data))
					throw new CommentRateLimitedError();

				handleCommentSuccess(data);
				announce("Reply posted");

				setScrollTarget(data.id);
				if (setEditor)
					setEditor((editor) =>
						editor?.kind === "reply" && editor.id === replyingTo
							? null
							: editor,
					);
				else setLocalReply((id) => (id === replyingTo ? null : id));
			},
			[
				user,
				optimisticComments,
				videoId,
				setOptimisticComments,
				handleCommentSuccess,
				announce,
				setEditor,
			],
		);

		const handleCancelReply = useCallback(() => {
			setReplyingTo(null);
		}, [setReplyingTo]);

		const handleStartReply = useCallback(
			(id: Comment.CommentId) => {
				if (!user) setShowAuthOverlay(true);
				else setReplyingTo(id);
			},
			[user, setShowAuthOverlay, setReplyingTo],
		);

		const handleDeleteComment = useCallback(
			async (
				commentId: Comment.CommentId,
				parentId: Comment.CommentId | null,
			) => {
				try {
					await deleteComment({
						commentId,
						parentId,
						videoId,
					});
					setComments((prev) => prev.filter((c) => c.id !== commentId));
					announce("Comment deleted");
				} catch (error) {
					console.error("Failed to delete comment:", error);
					toast.error("Couldn't delete the comment. Please try again.");
				}
			},
			[videoId, setComments, announce],
		);

		return (
			<Comments.Shell
				commentInputProps={{
					onSubmit: handleNewComment,
					disabled: commentsDisabled,
				}}
				setShowAuthOverlay={props.setShowAuthOverlay}
				commentsContainerRef={commentsContainerRef}
				videoId={props.videoId}
				mobileLauncher={
					composer && composer.editor?.kind !== "comment" && !replyRoot ? (
						<button
							type="button"
							disabled={!composer.launcher}
							onClick={composer.launcher?.open}
							className="flex gap-2 items-center justify-center h-11 w-full rounded-lg font-medium text-ui text-fg-2 transition-colors enabled:hover:bg-app-hover disabled:opacity-50 disabled:cursor-not-allowed focus-ring lg:hidden"
						>
							<MessageCircle className="size-4" aria-hidden />
							Add a comment
						</button>
					) : null
				}
				ownerName={props.ownerName}
				canRecordMedia={props.canRecordMedia}
				onOptimisticComment={(comment) => {
					startTransition(() => {
						setOptimisticComments(comment);
					});
				}}
				onCommentSuccess={handleCommentSuccess}
			>
				<p className="sr-only" aria-live="polite">
					{announcement}
				</p>
				{commentsDisabled ? (
					<div className="px-4 py-2 space-y-1 h-full">
						<EmptyState commentsDisabled={commentsDisabled} />
					</div>
				) : rootComments.length === 0 ? (
					<EmptyState />
				) : (
					// biome-ignore lint/a11y/useSemanticElements: Safari VoiceOver drops list semantics from unstyled lists.
					<ul
						ref={listRef}
						// biome-ignore lint/a11y/noRedundantRoles: Safari VoiceOver drops list semantics from unstyled lists.
						role="list"
						aria-label="Comments"
						className="px-4 py-2 space-y-1"
					>
						{/* One flat keyed list: nested arrays would scope keys per segment,
						    and a run folding or opening would remount the cards after it. */}
						{segments.flatMap((segment) => {
							if (segment.kind === "run" && !expandedRuns.has(segment.key)) {
								return (
									<li key={segment.key}>
										<ReactionRun
											buttonRef={runControlRef(`run:${segment.key}`)}
											reactions={segment.comments}
											viewerId={user?.id}
											onExpand={() => expandRun(segment.key)}
										/>
									</li>
								);
							}
							const list =
								segment.kind === "run" ? segment.comments : [segment.comment];
							const rows = list.map((comment) => {
								const replies = repliesByRoot.get(comment.id) ?? EMPTY_REPLIES;
								return (
									// clientKey pins a just-uploaded comment to its optimistic
									// card's mount, so the settle can't restart its playback.
									<li key={comment.clientKey ?? comment.id}>
										<CommentComponent
											comment={comment}
											replies={replies}
											onReply={handleStartReply}
											replyingToId={replyRoot === comment ? replyingTo : null}
											handleReply={handleReply}
											onCancelReply={handleCancelReply}
											onDelete={handleDeleteComment}
											onSeek={onSeek}
										/>
									</li>
								);
							});
							if (segment.kind !== "run") return rows;
							return [
								<li key={`${segment.key}-less`}>
									<AppButton
										ref={runControlRef(`less:${segment.key}`)}
										variant="ghost"
										size="md"
										onClick={() => foldRun(segment.key)}
										className="-mx-2 text-caption"
									>
										Show less
									</AppButton>
								</li>,
								...rows,
							];
						})}
					</ul>
				)}
			</Comments.Shell>
		);
	}),
	{
		Shell: (
			props: PropsWithChildren<{
				setShowAuthOverlay: (v: boolean) => void;
				commentInputProps?: {
					onSubmit?: (content: string) => void | Promise<void>;
					disabled?: boolean;
				};
				commentsContainerRef?: React.RefObject<HTMLDivElement | null>;
				mobileLauncher?: React.ReactNode;
				videoId?: Video.VideoId;
				/** Whose video this is, for the composer's placeholder. */
				ownerName?: string | null;
				canRecordMedia?: boolean;
				onOptimisticComment?: (comment: CommentType) => void;
				onCommentSuccess?: (comment: CommentType) => void;
			}>,
		) => (
			<>
				{/* Desktop: the list scrolls inside the rail and fades under the tabs
				    once there is something above. Phones: it is part of the page. */}
				<div
					ref={props.commentsContainerRef}
					onScroll={(event) => {
						const el = event.currentTarget;
						const scrolled = el.scrollTop > 0 ? "true" : "false";
						if (el.dataset.scrolled !== scrolled)
							el.dataset.scrolled = scrolled;
					}}
					className="lg:overflow-y-auto lg:flex-1 lg:min-h-0 lg:data-[scrolled=true]:[mask-image:linear-gradient(to_bottom,transparent,black_16px)]"
				>
					{props.children}
				</div>

				{!props.commentInputProps?.disabled && props.videoId && (
					<>
						{props.mobileLauncher}
						<div className="hidden flex-none p-3 border-t border-app-line bg-app-surface lg:block">
							<ActivityComposer
								videoId={props.videoId}
								ownerName={props.ownerName}
								onSubmit={(content) =>
									props.commentInputProps?.onSubmit?.(content)
								}
								setShowAuthOverlay={props.setShowAuthOverlay}
								canRecordMedia={props.canRecordMedia}
								onOptimisticComment={props.onOptimisticComment}
								onCommentSuccess={props.onCommentSuccess}
							/>
						</div>
					</>
				)}
			</>
		),
		Skeleton: (props: { setShowAuthOverlay: (v: boolean) => void }) => (
			<Comments.Shell {...props} commentInputProps={{ disabled: true }} />
		),
	},
);
