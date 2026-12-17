import type { Comment } from "@cap/web-domain";
import clsx from "clsx";
import { Check, Link2, Reply, Trash2, X } from "lucide-react";
import { motion } from "motion/react";
import { useSearchParams } from "next/navigation";
import type React from "react";
import { memo, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { Icon } from "@/components/app-ui/icon";
import { LinkifiedText } from "@/components/LinkifiedText";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { Tooltip } from "@/components/Tooltip";
import type { CommentType } from "../../../Share";
import { MediaCommentBody } from "../../media-comment/MediaCommentBody";
import { isMediaComment } from "../../media-comment/media-comment-types";
import { RelativeTime } from "../../RelativeTime";
import { firstName, useActivityContext } from "./activity-context";
import CommentInput from "./CommentInput";
import { DeleteCommentDialog } from "./DeleteCommentDialog";
import { formatTimeAgo, formatTimestamp } from "./utils";

const EMPTY_REPLIES: CommentType[] = [];

const formatCommentTime = (seconds: number) => {
	const total = Math.max(0, Math.floor(seconds));
	const hours = Math.floor(total / 3600);
	const minutes = Math.floor((total % 3600) / 60);
	const secs = String(total % 60).padStart(2, "0");
	return hours > 0
		? `${hours}:${String(minutes).padStart(2, "0")}:${secs}`
		: `${minutes}:${secs}`;
};

const rowActionClass =
	"flex justify-center items-center rounded-lg size-8 [@media(pointer:coarse)]:size-10 text-fg-3 transition-[color,background-color,opacity] duration-150 focus-ring";
const quietHover = "hover:bg-app-hover hover:text-fg-1";
const revealOnHover =
	"opacity-0 group-hover/comment:opacity-100 focus-visible:opacity-100 [@media(hover:none)]:opacity-100";

const jumpChipClass =
	"hit inline-flex shrink-0 items-center px-1.5 h-5 rounded-md text-caption font-medium tabular-nums transition-colors duration-150 bg-app-accent-soft text-app-accent-text hover:bg-blue-4 focus-ring";

const JumpChip = ({
	timestamp,
	onSeek,
	className,
}: {
	timestamp: number;
	onSeek?: (time: number) => void;
	className?: string;
}) => (
	<button
		type="button"
		onClick={() => onSeek?.(Number(timestamp))}
		aria-label={`Jump to ${formatCommentTime(timestamp)}`}
		className={clsx(jumpChipClass, className)}
	>
		{formatCommentTime(timestamp)}
	</button>
);

const CommentComponent: React.FC<{
	comment: CommentType;
	replies: CommentType[];
	onReply: (commentId: Comment.CommentId) => void;
	replyingToId: Comment.CommentId | null;
	handleReply: (content: string, commentId: Comment.CommentId) => Promise<void>;
	onCancelReply: () => void;
	onDelete: (
		commentId: Comment.CommentId,
		parentId: Comment.CommentId | null,
	) => void;
	level?: number;
	onSeek?: (time: number) => void;
}> = ({
	comment,
	replies,
	onReply,
	replyingToId,
	handleReply,
	onCancelReply,
	onDelete,
	level = 0,
	onSeek,
}) => {
	const user = useCurrentUser();
	const { isScreenshot } = useActivityContext();
	const isReplying = replyingToId === comment.id;
	const isOwnComment = user?.id === comment.authorId;
	const commentParams = useSearchParams().get("comment");
	const replyParams = useSearchParams().get("reply");
	const [confirmingDelete, setConfirmingDelete] = useState(false);
	const [linkCopied, setLinkCopied] = useState(false);
	const linkCopiedTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
	// Mounted on first use and kept, so closing still animates while rows that
	// are never deleted pay nothing for the dialog.
	const [deleteDialogMounted, setDeleteDialogMounted] = useState(false);
	const replyButtonRef = useRef<HTMLButtonElement>(null);
	const wasReplying = useRef(isReplying);

	useEffect(
		() => () => {
			if (linkCopiedTimer.current) clearTimeout(linkCopiedTimer.current);
		},
		[],
	);

	const copyCommentLink = async () => {
		try {
			const url = new URL(window.location.href);
			url.searchParams.set("comment", comment.id);
			url.searchParams.delete("reply");
			await navigator.clipboard.writeText(url.toString());
			setLinkCopied(true);
			if (linkCopiedTimer.current) clearTimeout(linkCopiedTimer.current);
			linkCopiedTimer.current = setTimeout(() => setLinkCopied(false), 1600);
			toast.success("Comment link copied");
		} catch {
			toast.error("Couldn't copy comment link");
		}
	};

	// Closing a reply box unmounts the field that held focus, so hand it back to
	// Reply. Skipped when focus already moved on, such as to another reply box.
	useEffect(() => {
		if (wasReplying.current && !isReplying) {
			const active = document.activeElement;
			if (!active || active === document.body) {
				replyButtonRef.current?.focus({ preventScroll: true });
			}
		}
		wasReplying.current = isReplying;
	}, [isReplying]);

	const requestDelete = () => {
		setDeleteDialogMounted(true);
		setConfirmingDelete(true);
	};

	const canReply = true;
	const commentDate = new Date(comment.createdAt);
	// Screenshots have no playhead, so legacy 0:00 stamps on them stay hidden.
	const showJump =
		comment.timestamp !== null && !isScreenshot && Boolean(onSeek);
	const authorName = comment.authorName || "Anonymous";
	const authorId = `comment-${comment.id}-author`;

	const highlighted = (commentParams || replyParams) === comment.id;

	if (comment.type === "emoji" && replies.length === 0 && !isReplying) {
		const showReply = Boolean(user && canReply && !comment.sending);
		const showRemove = isOwnComment && !comment.sending;
		return (
			<article
				id={`comment-${comment.id}`}
				aria-labelledby={authorId}
				className={clsx(
					"group/comment flex flex-wrap gap-x-2 gap-y-1 items-center px-2 py-1 -mx-2 rounded-xl",
					comment.sending ? "opacity-40" : "opacity-100",
				)}
			>
				<div className="flex items-center flex-1 min-w-0 gap-2 basis-28">
					<div aria-hidden className="shrink-0">
						<SignedImageUrl
							image={comment.authorImage}
							name={authorName}
							className="size-6"
							letterClass="text-micro"
						/>
					</div>
					<div className="min-w-0">
						<p id={authorId} className="truncate font-medium text-ui text-fg-1">
							{authorName}
						</p>
						<p className="text-caption text-fg-2">
							<RelativeTime date={commentDate} format={formatTimeAgo} />
						</p>
					</div>
					<span className="sr-only">reacted</span>
					<span
						data-comment-text
						className="text-base leading-none font-emoji shrink-0"
					>
						{comment.content}
					</span>
				</div>
				<div className="flex items-center gap-2 ml-auto shrink-0 min-h-10">
					{showJump && comment.timestamp !== null && (
						<JumpChip timestamp={comment.timestamp} onSeek={onSeek} />
					)}
					{(showReply || showRemove) && (
						<div className="flex gap-0.5 items-center shrink-0">
							{showReply && (
								<Tooltip content="Reply">
									<button
										ref={replyButtonRef}
										type="button"
										aria-label={`Reply to ${authorName}`}
										onClick={() => onReply(comment.id)}
										className={clsx(rowActionClass, quietHover, revealOnHover)}
									>
										<Icon icon={Reply} size={14} />
									</button>
								</Tooltip>
							)}
							{showRemove && (
								<Tooltip content="Remove reaction">
									<button
										type="button"
										aria-label={
											showJump && comment.timestamp !== null
												? `Remove reaction at ${formatCommentTime(comment.timestamp)}`
												: "Remove reaction"
										}
										// Reacting again is one click, so this skips the confirm.
										onClick={() =>
											onDelete(comment.id, comment.parentCommentId)
										}
										className={clsx(rowActionClass, quietHover, revealOnHover)}
									>
										<Icon icon={X} size={14} />
									</button>
								</Tooltip>
							)}
						</div>
					)}
				</div>
			</article>
		);
	}

	const isMedia = isMediaComment(comment);
	const showReply = Boolean(user && !isReplying && canReply);
	const showCopyLink = !comment.sending;
	const showDelete = isOwnComment && !comment.sending;

	return (
		<article
			id={`comment-${comment.id}`}
			aria-labelledby={authorId}
			// No key here: the list already keys this component by clientKey, and
			// an id-derived key would force a remount at the optimistic→saved swap
			// (the id changes), restarting any playing media in the card.
			className={clsx(
				"space-y-1",
				// A media comment uploads for a while and carries its own progress
				// ring, ghosting it out for the duration would read as broken. Text
				// keeps the classic dim for its sub-second round trip.
				comment.sending && !isMedia ? "opacity-40" : "opacity-100",
			)}
		>
			<div className="group/comment relative isolate flex gap-2.5 items-start -mx-2 px-2 py-2 rounded-xl">
				{highlighted && (
					// A linked comment glows once when it scrolls into view, then
					// settles back so the thread reads normally.
					<motion.div
						aria-hidden
						initial={{ opacity: 0 }}
						viewport={{ once: true }}
						whileInView={{ opacity: [0, 1, 1, 0] }}
						transition={{
							duration: 2.4,
							times: [0, 0.1, 0.85, 1],
							ease: "easeOut",
							delay: 0.15,
						}}
						className="absolute inset-0 -z-10 rounded-xl pointer-events-none bg-app-accent-soft"
					/>
				)}
				<div aria-hidden className="mt-px shrink-0">
					{comment.authorName ? (
						<SignedImageUrl
							image={comment.authorImage}
							name={comment.authorName}
							className="size-6"
							letterClass="text-micro"
						/>
					) : (
						<span className="block rounded-full size-6 bg-app-sunken" />
					)}
				</div>
				<div className="grid flex-1 min-w-0 grid-cols-[minmax(0,1fr)_auto]">
					<div className="col-start-1 row-start-1 flex flex-wrap gap-x-2 gap-y-1 items-center min-w-0 min-h-6 pr-2">
						<p
							id={authorId}
							className="min-w-0 max-w-full font-medium truncate text-ui text-fg-1"
						>
							{authorName}
						</p>
						<Tooltip content={formatTimestamp(commentDate)}>
							<p className="whitespace-nowrap shrink-0 text-caption text-fg-2">
								<RelativeTime date={commentDate} format={formatTimeAgo} />
							</p>
						</Tooltip>
						{isMedia && showJump && comment.timestamp !== null && (
							<JumpChip timestamp={comment.timestamp} onSeek={onSeek} />
						)}
					</div>
					<div className="col-span-full row-start-2 text-body text-fg-1">
						{!isMedia && showJump && comment.timestamp !== null && (
							<JumpChip
								timestamp={comment.timestamp}
								onSeek={onSeek}
								className="mr-1.5 align-[1px]"
							/>
						)}
						{isMedia ? (
							<div className="mt-1 space-y-2">
								<MediaCommentBody comment={comment} compact />
								{comment.content && (
									<span
										data-comment-text
										className="block whitespace-pre-wrap [overflow-wrap:anywhere]"
									>
										<LinkifiedText text={comment.content} />
									</span>
								)}
							</div>
						) : (
							<span
								data-comment-text
								className="whitespace-pre-wrap [overflow-wrap:anywhere]"
							>
								<LinkifiedText text={comment.content} />
							</span>
						)}
					</div>
					{(showReply || showCopyLink || showDelete) && (
						<div className="flex col-start-2 row-start-1 gap-0.5 items-start opacity-0 transition-opacity duration-150 group-hover/comment:opacity-100 group-focus-within/comment:opacity-100 [@media(hover:none)]:opacity-100">
							{showReply && (
								<Tooltip content="Reply">
									<button
										ref={replyButtonRef}
										type="button"
										aria-label={`Reply to ${authorName}`}
										onClick={() => onReply(comment.id)}
										className={clsx(rowActionClass, quietHover)}
									>
										<Icon icon={Reply} size={14} />
									</button>
								</Tooltip>
							)}
							{showCopyLink && (
								<Tooltip content={linkCopied ? "Copied" : "Copy link"}>
									<button
										type="button"
										aria-label={`Copy link to ${authorName}'s comment`}
										onClick={() => void copyCommentLink()}
										className={clsx(
											rowActionClass,
											quietHover,
											linkCopied && "text-fg-1",
										)}
									>
										<Icon icon={linkCopied ? Check : Link2} size={14} />
									</button>
								</Tooltip>
							)}
							{showDelete && (
								<Tooltip content="Delete comment">
									<button
										type="button"
										aria-label={`Delete comment by ${authorName}`}
										onClick={requestDelete}
										className={clsx(
											rowActionClass,
											"hover:bg-app-danger-soft hover:text-app-danger-text",
										)}
									>
										<Icon icon={Trash2} size={14} />
									</button>
								</Tooltip>
							)}
						</div>
					)}
				</div>
			</div>

			{deleteDialogMounted && (
				<DeleteCommentDialog
					open={confirmingDelete}
					onOpenChange={setConfirmingDelete}
					onConfirm={() => onDelete(comment.id, comment.parentCommentId)}
				/>
			)}

			{isReplying && canReply && (
				<div className="pb-2 ml-8">
					<CommentInput
						replyId={comment.id}
						onSubmit={(content) => handleReply(content, comment.id)}
						onCancel={onCancelReply}
						placeholder={
							firstName(comment.authorName)
								? `Reply to ${firstName(comment.authorName)}…`
								: "Add a reply…"
						}
						showCancelButton={true}
						autoFocus={true}
					/>
				</div>
			)}

			{replies.length > 0 && (
				<div className="ml-[13px] pl-[19px] space-y-1 border-l border-app-line">
					{replies.map((reply) => (
						<CommentComponent
							key={reply.clientKey ?? reply.id}
							comment={reply}
							replies={EMPTY_REPLIES}
							onReply={onReply}
							replyingToId={replyingToId}
							handleReply={handleReply}
							onCancelReply={onCancelReply}
							onDelete={onDelete}
							level={level + 1}
							onSeek={onSeek}
						/>
					))}
				</div>
			)}
		</article>
	);
};

export default memo(CommentComponent);
