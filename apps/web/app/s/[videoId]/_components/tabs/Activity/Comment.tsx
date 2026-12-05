import type { Comment } from "@cap/web-domain";
import { faReply } from "@fortawesome/free-solid-svg-icons/faReply";
import { faTrash } from "@fortawesome/free-solid-svg-icons/faTrash";
import clsx from "clsx";
import { Reply, X } from "lucide-react";
import { motion } from "motion/react";
import { useSearchParams } from "next/navigation";
import type React from "react";
import { memo } from "react";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { Icon } from "@/components/app-ui/icon";
import { FontAwesomeIcon } from "@/components/FontAwesomeIcon";
import { LinkifiedText } from "@/components/LinkifiedText";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import { Tooltip } from "@/components/Tooltip";
import type { CommentType } from "../../../Share";
import { MediaCommentBody } from "../../media-comment/MediaCommentBody";
import { isMediaComment } from "../../media-comment/media-comment-types";
import { RelativeTime } from "../../RelativeTime";
import CommentInput from "./CommentInput";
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
	const isReplying = replyingToId === comment.id;
	const isOwnComment = user?.id === comment.authorId;
	const commentParams = useSearchParams().get("comment");
	const replyParams = useSearchParams().get("reply");

	const handleDelete = () => {
		if (window.confirm("Are you sure you want to delete this comment?")) {
			onDelete(comment.id, comment.parentCommentId);
		}
	};

	const canReply = true;
	const commentDate = new Date(comment.createdAt);

	const highlighted = (commentParams || replyParams) === comment.id;

	if (comment.type === "emoji" && replies.length === 0 && !isReplying) {
		return (
			<div
				id={`comment-${comment.id}`}
				className={clsx(
					"group/comment flex gap-2.5 items-center px-2 py-1.5 -mx-2 rounded-xl",
					level > 0 && "ml-[13px] pl-[19px]",
					comment.sending ? "opacity-40" : "opacity-100",
				)}
			>
				<SignedImageUrl
					image={comment.authorImage}
					name={comment.authorName || "Anonymous"}
					className="size-6 shrink-0"
					letterClass="text-micro"
				/>
				<p className="flex flex-1 gap-1.5 items-center min-w-0 text-ui text-fg-3">
					<span className="font-medium truncate text-fg-2">
						{comment.authorName || "Anonymous"}
					</span>
					<span className="shrink-0">reacted</span>
					<span
						data-comment-text
						className="text-base leading-none font-emoji shrink-0"
					>
						{comment.content}
					</span>
					{comment.timestamp !== null && (
						<button
							type="button"
							onClick={() => onSeek?.(Number(comment.timestamp))}
							aria-label={`Jump to ${formatCommentTime(comment.timestamp)}`}
							className="inline-flex items-center px-1.5 h-5 font-medium rounded-md transition-colors shrink-0 text-caption bg-blue-3 text-blue-11 hover:bg-blue-4 focus-visible:outline-none focus-visible:shadow-app-ring"
						>
							{formatCommentTime(comment.timestamp)}
						</button>
					)}
				</p>
				{user && canReply && !comment.sending && (
					<Tooltip content="Reply">
						<button
							type="button"
							aria-label="Reply"
							onClick={() => onReply(comment.id)}
							className="flex justify-center items-center rounded-md opacity-0 transition-opacity size-6 text-fg-3 hover:bg-app-hover hover:text-fg-1 group-hover/comment:opacity-100 focus-visible:opacity-100 focus-visible:outline-none focus-visible:shadow-app-ring [@media(hover:none)]:opacity-100"
						>
							<Icon icon={Reply} size={14} />
						</button>
					</Tooltip>
				)}
				{isOwnComment && !comment.sending ? (
					<Tooltip content="Remove reaction">
						<button
							type="button"
							aria-label="Remove reaction"
							onClick={handleDelete}
							className="flex justify-center items-center rounded-md opacity-0 transition-opacity size-6 text-fg-3 hover:bg-app-hover hover:text-fg-1 group-hover/comment:opacity-100 focus-visible:opacity-100 focus-visible:outline-none focus-visible:shadow-app-ring [@media(hover:none)]:opacity-100"
						>
							<Icon icon={X} size={14} />
						</button>
					</Tooltip>
				) : (
					<span className="text-caption text-fg-3 shrink-0">
						<RelativeTime date={commentDate} format={formatTimeAgo} />
					</span>
				)}
			</div>
		);
	}

	return (
		<div
			id={`comment-${comment.id}`}
			// No key here: the list already keys this component by clientKey, and
			// an id-derived key would force a remount at the optimistic→saved swap
			// (the id changes) — restarting any playing media in the card.
			className={clsx(
				"space-y-1",
				level > 0 ? "ml-[13px] border-l border-gray-4 pl-[19px]" : "",
				// A media comment uploads for a while and carries its own progress
				// ring — ghosting it out for the duration would read as broken. Text
				// keeps the classic dim for its sub-second round trip.
				comment.sending && !isMediaComment(comment)
					? "opacity-40"
					: "opacity-100",
			)}
		>
			<motion.div
				viewport={{ once: true }}
				whileInView={{
					backgroundColor: highlighted
						? ["rgba(0,144,255,0)", "rgba(0,144,255,0.08)"]
						: "rgba(0,144,255,0)",
				}}
				transition={{ duration: 0.6, ease: "easeOut", delay: 0.15 }}
				className="group/comment flex gap-2.5 items-start -mx-2 px-2 py-2 rounded-xl"
			>
				{comment.authorName ? (
					<SignedImageUrl
						image={comment.authorImage}
						name={comment.authorName}
						className="mt-px size-6 shrink-0"
						letterClass="text-xs"
					/>
				) : (
					<span
						aria-hidden
						className="mt-px rounded-full size-6 shrink-0 bg-gray-4"
					/>
				)}
				<div className="flex-1 min-w-0">
					<div className="flex gap-2 items-center min-w-0 h-6">
						<p className="text-[13px] font-medium leading-5 truncate text-gray-12">
							{comment.authorName || "Anonymous"}
						</p>
						<Tooltip content={formatTimestamp(commentDate)}>
							<p className="text-xs leading-5 whitespace-nowrap text-gray-9">
								<RelativeTime date={commentDate} format={formatTimeAgo} />
							</p>
						</Tooltip>
						<div className="flex gap-0.5 items-center ml-auto opacity-0 transition-opacity duration-150 group-hover/comment:opacity-100 group-focus-within/comment:opacity-100 [@media(hover:none)]:opacity-100">
							{user && !isReplying && canReply && (
								<Tooltip content="Reply">
									<button
										type="button"
										aria-label="Reply"
										onClick={() => onReply(comment.id)}
										className="flex justify-center items-center rounded-md transition-colors size-6 text-gray-9 hover:bg-gray-3 hover:text-gray-12 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-8"
									>
										<FontAwesomeIcon className="size-[11px]" icon={faReply} />
									</button>
								</Tooltip>
							)}
							{isOwnComment && !comment.sending && (
								<Tooltip content="Delete comment">
									<button
										type="button"
										aria-label="Delete comment"
										onClick={handleDelete}
										className="flex justify-center items-center rounded-md transition-colors size-6 text-gray-9 hover:bg-red-50 hover:text-red-500 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-8"
									>
										<FontAwesomeIcon className="size-[11px]" icon={faTrash} />
									</button>
								</Tooltip>
							)}
						</div>
					</div>
					<div className="text-sm leading-[1.375rem] text-gray-12">
						{comment.timestamp !== null && (
							<button
								type="button"
								onClick={() => {
									onSeek?.(Number(comment.timestamp));
								}}
								aria-label={`Jump to ${formatCommentTime(comment.timestamp)}`}
								className="inline-flex items-center px-1.5 mr-1.5 h-5 align-[1px] text-xs font-medium tabular-nums leading-none rounded-md transition-colors bg-blue-3 text-blue-11 hover:bg-blue-4 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-8"
							>
								{formatCommentTime(comment.timestamp)}
							</button>
						)}
						{isMediaComment(comment) ? (
							<div className="mt-1.5 space-y-2">
								<MediaCommentBody comment={comment} compact />
								{comment.content && (
									<span
										data-comment-text
										className="block leading-[1.375rem] whitespace-pre-wrap [overflow-wrap:anywhere]"
									>
										<LinkifiedText text={comment.content} />
									</span>
								)}
							</div>
						) : (
							<span
								data-comment-text
								className="leading-[1.375rem] whitespace-pre-wrap [overflow-wrap:anywhere]"
							>
								<LinkifiedText text={comment.content} />
							</span>
						)}
					</div>
				</div>
			</motion.div>

			{isReplying && canReply && (
				<div className="pb-2 ml-8">
					<CommentInput
						onSubmit={(content) => handleReply(content, comment.id)}
						onCancel={onCancelReply}
						placeholder="Write a reply..."
						showCancelButton={true}
						autoFocus={true}
					/>
				</div>
			)}

			{replies.length > 0 && (
				<div className="space-y-1">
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
							level={1}
							onSeek={onSeek}
						/>
					))}
				</div>
			)}
		</div>
	);
};

export default memo(CommentComponent);
