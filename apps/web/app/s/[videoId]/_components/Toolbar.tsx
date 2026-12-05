import { Button } from "@cap/ui";
// type-only on purpose: a value import of @cap/web-domain drags the whole
// effect runtime (~250 KB gz) into the share page's entry chunk. The branded
// ids carry no constraints, so plain casts replace `.make()` losslessly.
import type { Comment } from "@cap/web-domain";
import { MessageCircle } from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import dynamic from "next/dynamic";
import { startTransition, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { newComment } from "@/actions/videos/new-comment";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import type { CommentType } from "../Share";
import type { VideoData } from "../types";
import { AuthOverlay } from "./AuthOverlayLazy";
import { RecordActionButtons } from "./media-comment/record-actions";
import type { RecordIntentKind } from "./timeline/TimelineComposer";
import { handleEmojiReaction, REACTIONS } from "./toolbar-reactions";

// Capture and upload code stays out of the page bundle until someone records.
const RecorderSurface = dynamic(
	() => import("./timeline/recording/RecorderSurface"),
	{ ssr: false },
);

const MotionButton = motion.create(Button);

// million-ignore
interface ToolbarProps {
	data: VideoData;
	onOptimisticComment?: (comment: CommentType) => void;
	onCommentSuccess?: (comment: CommentType) => void;
	disableComments?: boolean;
	disableReactions?: boolean;
	/** Owner is on Pro and the viewer is signed in; uploads re-check server-side. */
	canRecordMedia?: boolean;
}

interface EmojiButtonProps {
	label: string;
	emoji: string;
	onClick: () => void;
}

// Hover is gated on (hover: hover): on touch screens a tap leaves :hover set,
// which would paint a grey disc behind the emoji until the next tap elsewhere.
const EmojiButton = ({ label, emoji, onClick }: EmojiButtonProps) => (
	<motion.button
		layout
		type="button"
		whileTap={{ scale: 0.82 }}
		transition={{ type: "spring", stiffness: 600, damping: 20 }}
		className="group/emoji flex justify-center items-center h-11 w-full text-2xl leading-none rounded-xl font-emoji select-none transition-colors [-webkit-tap-highlight-color:transparent] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-9 [@media(hover:hover)]:hover:bg-gray-3 sm:size-10 sm:rounded-full"
		aria-label={label}
		onClick={onClick}
	>
		<span
			aria-hidden
			className="inline-block transition-transform duration-200 ease-[cubic-bezier(0.34,1.56,0.64,1)] [@media(hover:hover)]:group-hover/emoji:-rotate-[8deg] [@media(hover:hover)]:group-hover/emoji:scale-125 motion-reduce:transition-none motion-reduce:transform-none"
		>
			{emoji}
		</span>
	</motion.button>
);

export const Toolbar = ({
	data,
	onOptimisticComment,
	onCommentSuccess,
	disableComments,
	disableReactions,
	canRecordMedia = false,
}: ToolbarProps) => {
	const user = useCurrentUser();
	const [commentBoxOpen, setCommentBoxOpen] = useState(false);
	const [comment, setComment] = useState("");
	const [posting, setPosting] = useState(false);
	const postingRef = useRef(false);
	const [showAuthOverlay, setShowAuthOverlay] = useState(false);
	const [recordIntent, setRecordIntent] = useState<{
		kind: RecordIntentKind;
		t: number;
	} | null>(null);
	const canComment = !disableComments;
	const canReact = !disableReactions;

	const startRecording = (kind: RecordIntentKind) => {
		// Anchor to the playhead like a text comment, pause, and fold the box
		// away — the floating recorder takes over from here.
		const videoElement = document.querySelector("video") as HTMLVideoElement;
		const t = data.isScreenshot ? 0 : videoElement?.currentTime || 0;
		videoElement?.pause();
		setCommentBoxOpen(false);
		setComment("");
		setRecordIntent({ kind, t });
	};

	const handleEmojiClick = (emoji: string) => {
		handleEmojiReaction({
			emoji,
			canReact,
			user,
			onRequireAuth: () => setShowAuthOverlay(true),
			onReact: async (chosenEmoji, authedUser) => {
				const videoElement = document.querySelector(
					"video",
				) as HTMLVideoElement;
				const currentTime = data.isScreenshot
					? null
					: videoElement?.currentTime || 0;
				const optimisticComment: CommentType = {
					id: `temp-${Date.now()}` as Comment.CommentId,
					authorId: authedUser.id,
					authorName: authedUser.name,
					authorImage: authedUser.imageUrl,
					content: chosenEmoji,
					createdAt: new Date(),
					videoId: data.id,
					parentCommentId: "" as Comment.CommentId,
					type: "emoji",
					timestamp: currentTime,
					updatedAt: new Date(),
					mediaKey: null,
					mediaDuration: null,
					mediaMeta: null,
					sending: true,
				};

				onOptimisticComment?.(optimisticComment);

				try {
					const newCommentData = await newComment({
						content: chosenEmoji,
						videoId: data.id,
						authorImage: authedUser.imageUrl,
						parentCommentId: "" as Comment.CommentId,
						type: "emoji",
						timestamp: currentTime,
					});
					startTransition(() => {
						onCommentSuccess?.(newCommentData);
					});
				} catch (error) {
					console.error("Error posting comment:", error);
					toast.error("Couldn't add your reaction. Please try again.");
				}
			},
		});
	};

	const handleCommentSubmit = async () => {
		if (!canComment || comment.length === 0 || !user || postingRef.current) {
			return;
		}
		postingRef.current = true;
		setPosting(true);
		const videoElement = document.querySelector("video") as HTMLVideoElement;
		const currentTime = data.isScreenshot
			? null
			: videoElement?.currentTime || 0;
		const optimisticComment: CommentType = {
			id: `temp-${Date.now()}` as Comment.CommentId,
			authorId: user.id,
			authorName: user.name,
			authorImage: user.imageUrl,
			content: comment,
			createdAt: new Date(),
			videoId: data.id,
			parentCommentId: "" as Comment.CommentId,
			type: "text",
			timestamp: currentTime,
			updatedAt: new Date(),
			mediaKey: null,
			mediaDuration: null,
			mediaMeta: null,
			sending: true,
		};

		onOptimisticComment?.(optimisticComment);

		try {
			const newCommentData = await newComment({
				content: comment,
				videoId: data.id,
				authorImage: user.imageUrl,
				parentCommentId: "" as Comment.CommentId,
				type: "text",
				timestamp: currentTime,
			});
			startTransition(() => {
				onCommentSuccess?.(newCommentData);
			});
			setCommentBoxOpen(false);
			setComment("");
		} catch (error) {
			console.error("Error posting comment:", error);
			toast.error("Couldn't post your comment. Please try again.");
		} finally {
			postingRef.current = false;
			setPosting(false);
		}
	};

	useEffect(() => {
		if (!canComment) return;

		const handleKeyPress = (e: KeyboardEvent) => {
			if (
				e.key.toLowerCase() === "c" &&
				!commentBoxOpen &&
				!e.metaKey &&
				!e.ctrlKey &&
				!e.altKey &&
				!e.shiftKey &&
				!(
					e.target instanceof HTMLInputElement ||
					e.target instanceof HTMLTextAreaElement
				)
			) {
				e.preventDefault();
				if (!user) {
					setShowAuthOverlay(true);
					return;
				}
				const videoElement = document.querySelector(
					"video",
				) as HTMLVideoElement;
				if (videoElement) {
					videoElement.pause();
				}
				setCommentBoxOpen(true);
			}
		};

		window.addEventListener("keydown", handleKeyPress);
		return () => {
			window.removeEventListener("keydown", handleKeyPress);
		};
	}, [canComment, commentBoxOpen, user]);

	const handleCommentClick = () => {
		if (!canComment) return;
		if (!user) {
			setShowAuthOverlay(true);
			return;
		}
		const videoElement = document.querySelector("video") as HTMLVideoElement;
		if (videoElement) {
			videoElement.pause();
		}
		setCommentBoxOpen(true);
	};

	if (!canComment && !canReact) {
		return null;
	}

	return (
		<>
			<motion.div
				layout
				className="flex overflow-hidden p-1.5 mx-auto w-full max-w-full bg-white rounded-2xl shadow-app-md sm:w-fit sm:rounded-full"
			>
				<AnimatePresence initial={false} mode="popLayout">
					{commentBoxOpen && canComment ? (
						<motion.div
							layout
							key="comment-box"
							initial={{ scale: 0.9 }}
							animate={{ scale: 1 }}
							className="flex flex-wrap gap-2 justify-between items-center w-full sm:flex-nowrap"
						>
							{/* 16px on phones: anything smaller makes iOS zoom the page
							    when the field takes focus. */}
							<motion.input
								layout
								autoFocus
								type="text"
								value={comment}
								onChange={(e) => setComment(e.target.value)}
								placeholder="Add a comment"
								className="flex-1 px-3 h-10 min-w-0 text-base rounded-xl outline-none basis-full bg-gray-2 sm:h-full sm:text-sm sm:bg-transparent sm:basis-auto sm:rounded-none"
								maxLength={255}
								onKeyDown={(e) => {
									if (e.key === "Enter" && !e.nativeEvent.isComposing) {
										e.preventDefault();
										handleCommentSubmit();
									}
									if (e.key === "Escape") {
										setCommentBoxOpen(false);
										setComment("");
									}
								}}
							/>
							<motion.div
								layout="position"
								className="flex gap-2 items-center ml-auto"
							>
								{canRecordMedia && (
									// preventDefault on the way down: the input is focused, and
									// letting its blur run first would shuffle layout under the
									// click. Screen/camera/voice replies from right here.
									<div
										className="flex items-center gap-0.5 pr-1"
										onPointerDown={(event) => event.preventDefault()}
									>
										<RecordActionButtons onSelect={startRecording} />
									</div>
								)}
								<MotionButton
									disabled={comment.length === 0 || posting}
									variant="primary"
									size="sm"
									layout="position"
									onClick={() => {
										handleCommentSubmit();
									}}
								>
									Comment
								</MotionButton>
								<MotionButton
									variant="gray"
									size="sm"
									layout="position"
									onClick={() => {
										setCommentBoxOpen(false);
										setComment("");
									}}
								>
									Cancel
								</MotionButton>
							</motion.div>
						</motion.div>
					) : (
						<motion.div
							layout
							key="toolbar"
							initial={{ scale: 0.9 }}
							animate={{ scale: 1 }}
							exit={{ scale: 0.9 }}
							transition={{ duration: 0.2, ease: "easeInOut" }}
							className="flex flex-col gap-1.5 w-full sm:flex-row sm:items-center sm:w-fit"
						>
							{canReact && (
								<div className="grid grid-flow-col auto-cols-fr w-full sm:flex sm:gap-1 sm:w-fit">
									{REACTIONS.map((reaction) => (
										<EmojiButton
											key={reaction.emoji}
											emoji={reaction.emoji}
											label={reaction.label}
											onClick={() => handleEmojiClick(reaction.emoji)}
										/>
									))}
								</div>
							)}

							{canReact && canComment && (
								<div className="hidden mx-2 w-px h-5 sm:block bg-gray-4" />
							)}

							{canComment && (
								<>
									<button
										type="button"
										onClick={handleCommentClick}
										className="flex gap-2 items-center px-3 w-full h-10 text-sm text-left rounded-xl border transition-colors border-gray-4 bg-gray-2 text-gray-10 [-webkit-tap-highlight-color:transparent] active:bg-gray-3 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-9 sm:hidden"
									>
										<MessageCircle
											className="size-4 shrink-0 text-gray-9"
											aria-hidden
										/>
										Add a comment
									</button>
									<MotionButton
										onClick={handleCommentClick}
										variant="dark"
										layout="position"
										kbd="c"
										size="sm"
										className="hidden w-fit sm:flex"
									>
										Comment
									</MotionButton>
								</>
							)}
						</motion.div>
					)}
				</AnimatePresence>
			</motion.div>

			{recordIntent && (
				<RecorderSurface
					kind={recordIntent.kind}
					timestamp={recordIntent.t}
					videoId={data.id}
					onOptimisticComment={onOptimisticComment}
					onCommentSuccess={onCommentSuccess}
					onClose={() => setRecordIntent(null)}
					// The toolbar pill clips overflow and sits mid-page; the panel
					// belongs on the fixed bottom-center spot with the screen bar.
					placement="floating"
				/>
			)}

			<AuthOverlay
				isOpen={showAuthOverlay}
				onClose={() => setShowAuthOverlay(false)}
			/>
		</>
	);
};
