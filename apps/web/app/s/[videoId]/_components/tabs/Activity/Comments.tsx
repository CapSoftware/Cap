// type-only on purpose: a value import of @cap/web-domain drags the whole
// effect runtime (~250 KB gz) into the share page's entry chunk. The branded
// ids carry no constraints, so plain casts replace `.make()` losslessly.
import type { Comment, User, Video } from "@cap/web-domain";
import { faCommentSlash } from "@fortawesome/free-solid-svg-icons/faCommentSlash";
import { useSearchParams } from "next/navigation";
import type React from "react";
import {
	forwardRef,
	type PropsWithChildren,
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
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import type { CommentType } from "../../../Share";
import { ActivityComposer } from "./ActivityComposer";
import CommentComponent from "./Comment";
import EmptyState from "./EmptyState";

const EMPTY_REPLIES: CommentType[] = [];

type Segment =
	| { kind: "single"; comment: CommentType }
	| { kind: "run"; key: string; comments: CommentType[] };

const firstName = (name: string | null | undefined) =>
	name?.trim().split(/\s+/)[0] || "Someone";

function describeRun(reactions: CommentType[], viewerId?: string | null) {
	const names: string[] = [];
	for (const reaction of reactions) {
		const name =
			viewerId && reaction.authorId === viewerId
				? "You"
				: firstName(reaction.authorName);
		if (!names.includes(name)) names.push(name);
	}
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
}: {
	reactions: CommentType[];
	viewerId?: string | null;
	onExpand: () => void;
}) {
	const shown = reactions.slice(-6);
	const description = describeRun(reactions, viewerId);
	return (
		<button
			type="button"
			onClick={onExpand}
			aria-label={`${description}. Show all ${reactions.length} reactions`}
			className="group/run flex gap-2.5 items-center px-2 -mx-2 w-[calc(100%+1rem)] h-10 text-left rounded-lg transition-colors duration-150 text-caption text-fg-3 hover:bg-app-hover focus-visible:outline-none focus-visible:shadow-app-ring"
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
			<span className="tabular-nums shrink-0">{reactions.length}</span>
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

		const [replyingTo, setReplyingTo] = useState<Comment.CommentId | null>(
			null,
		);

		const commentsContainerRef = useRef<HTMLDivElement>(null);

		useEffect(() => {
			if (commentParams || replyParams) return;
			if (commentsContainerRef.current) {
				commentsContainerRef.current.scrollTop =
					commentsContainerRef.current.scrollHeight;
			}
		}, [commentParams, replyParams]);

		const scrollToBottom = useCallback(() => {
			if (commentsContainerRef.current) {
				commentsContainerRef.current.scrollTo({
					top: commentsContainerRef.current.scrollHeight,
					behavior: "smooth",
				});
			}
		}, []);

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

		const [expandedRuns, setExpandedRuns] = useState<Set<string>>(
			() => new Set(),
		);

		// Back-to-back reactions with no replies fold into one line, so a burst
		// of emoji doesn't push the written comments out of view. A run opens on
		// click, and never folds a reaction someone is replying to or linked to.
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

			// Get current video time from the video element
			const videoElement = document.querySelector("video") as HTMLVideoElement;
			const currentTime = videoElement?.currentTime || 0;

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

			const data = await newComment({
				content,
				videoId,
				authorImage: user.imageUrl,
				parentCommentId: "" as Comment.CommentId,
				type: "text",
				timestamp: currentTime,
			});
			handleCommentSuccess(data);
		};

		const handleReply = useCallback(
			async (content: string, replyingTo: Comment.CommentId) => {
				if (!user) return;

				const videoElement = document.querySelector(
					"video",
				) as HTMLVideoElement;
				const currentTime = videoElement?.currentTime || 0;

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

				handleCommentSuccess(data);

				const newReplyElement = document.getElementById(`comment-${data.id}`);
				if (newReplyElement) {
					newReplyElement.scrollIntoView({
						behavior: "smooth",
						block: "center",
					});
				}
				setReplyingTo(null);
			},
			[
				user,
				optimisticComments,
				videoId,
				setOptimisticComments,
				handleCommentSuccess,
			],
		);

		const handleCancelReply = useCallback(() => {
			setReplyingTo(null);
		}, []);

		const handleStartReply = useCallback(
			(id: Comment.CommentId) => {
				if (!user) setShowAuthOverlay(true);
				else setReplyingTo(id);
			},
			[user, setShowAuthOverlay],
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
				} catch (error) {
					console.error("Failed to delete comment:", error);
					toast.error("Couldn't delete the comment. Please try again.");
				}
			},
			[videoId, setComments],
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
				ownerName={props.ownerName}
				canRecordMedia={props.canRecordMedia}
				onOptimisticComment={(comment) => {
					startTransition(() => {
						setOptimisticComments(comment);
					});
				}}
				onCommentSuccess={handleCommentSuccess}
			>
				{commentsDisabled ? (
					<div className="px-4 py-2 space-y-1 h-full">
						<EmptyState
							icon={<FontAwesomeIcon icon={faCommentSlash} />}
							commentsDisabled={commentsDisabled}
						/>
					</div>
				) : rootComments.length === 0 ? (
					<EmptyState />
				) : (
					<div className="px-4 py-2 space-y-1">
						{/* One flat keyed list: nested arrays would scope keys per segment,
						    and a run folding or opening would remount the cards after it. */}
						{segments.flatMap((segment) => {
							if (segment.kind === "run" && !expandedRuns.has(segment.key)) {
								return (
									<ReactionRun
										key={segment.key}
										reactions={segment.comments}
										viewerId={user?.id}
										onExpand={() =>
											setExpandedRuns((current) =>
												new Set(current).add(segment.key),
											)
										}
									/>
								);
							}
							const list =
								segment.kind === "run" ? segment.comments : [segment.comment];
							return list.map((comment) => {
								const replies = repliesByRoot.get(comment.id) ?? EMPTY_REPLIES;
								return (
									<CommentComponent
										// clientKey pins a just-uploaded comment to its optimistic
										// card's mount, so the settle can't restart its playback.
										key={comment.clientKey ?? comment.id}
										comment={comment}
										replies={replies}
										onReply={handleStartReply}
										replyingToId={
											replyingTo === comment.id ||
											replies.some((reply) => reply.id === replyingTo)
												? replyingTo
												: null
										}
										handleReply={handleReply}
										onCancelReply={handleCancelReply}
										onDelete={handleDeleteComment}
										onSeek={onSeek}
									/>
								);
							});
						})}
					</div>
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
				videoId?: Video.VideoId;
				/** Whose video this is, for the composer's placeholder. */
				ownerName?: string | null;
				canRecordMedia?: boolean;
				onOptimisticComment?: (comment: CommentType) => void;
				onCommentSuccess?: (comment: CommentType) => void;
			}>,
		) => (
			<>
				<div
					ref={props.commentsContainerRef}
					className="overflow-y-auto flex-1 min-h-0"
				>
					{props.children}
				</div>

				{!props.commentInputProps?.disabled && props.videoId && (
					<div className="flex-none p-2 border-t border-gray-5 bg-gray-2">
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
				)}
			</>
		),
		Skeleton: (props: { setShowAuthOverlay: (v: boolean) => void }) => (
			<Comments.Shell {...props} commentInputProps={{ disabled: true }} />
		),
	},
);
