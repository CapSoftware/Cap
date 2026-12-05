// type-only on purpose: a value import of @cap/web-domain drags the whole
// effect runtime (~250 KB gz) into the share page's entry chunk. The branded
// ids carry no constraints, so plain casts replace `.make()` losslessly.
import type { Comment } from "@cap/web-domain";
import clsx from "clsx";
import { MessageCircle } from "lucide-react";
import {
	AnimatePresence,
	type MotionValue,
	motion,
	useMotionValue,
	useReducedMotion,
	useSpring,
	useTransform,
} from "motion/react";
import dynamic from "next/dynamic";
import { startTransition, useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { newComment } from "@/actions/videos/new-comment";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { Kbd } from "@/components/app-ui/kbd";
import type { CommentType } from "../Share";
import type { VideoData } from "../types";
import { AuthOverlay } from "./AuthOverlayLazy";
import { RecordActionButtons } from "./media-comment/record-actions";
import { emitReaction } from "./reactions/reaction-bus";
import type { RecordIntentKind } from "./timeline/TimelineComposer";
import { handleEmojiReaction, REACTIONS } from "./toolbar-reactions";

// Capture and upload code stays out of the page bundle until someone records.
const RecorderSurface = dynamic(
	() => import("./timeline/recording/RecorderSurface"),
	{ ssr: false },
);

const MotionButton = motion.create(AppButton);

// million-ignore
interface ToolbarProps {
	data: VideoData;
	onOptimisticComment?: (comment: CommentType) => void;
	onCommentSuccess?: (comment: CommentType) => void;
	disableComments?: boolean;
	disableReactions?: boolean;
	/** Owner is on Pro and the viewer is signed in; uploads re-check server-side. */
	canRecordMedia?: boolean;
	reactionCounts?: ReadonlyMap<string, { count: number; mine: boolean }>;
}

interface EmojiButtonProps {
	label: string;
	emoji: string;
	count: number;
	mine: boolean;
	pointerX: MotionValue<number>;
	reduceMotion: boolean;
	onClick: () => void;
}

const MAGNIFY_RADIUS = 96;
const MAGNIFY_PEAK = 1.5;

/** Seven small copies of the emoji thrown out of the button, then gone. */
function burstFrom(button: HTMLElement, emoji: string) {
	if (typeof button.animate !== "function") return;
	const count = 7;
	for (let i = 0; i < count; i++) {
		const particle = document.createElement("span");
		particle.textContent = emoji;
		particle.setAttribute("aria-hidden", "true");
		particle.className =
			"pointer-events-none absolute left-1/2 top-1/2 z-10 text-base leading-none font-emoji";
		button.appendChild(particle);
		const angle = (Math.PI * 2 * i) / count + (Math.random() - 0.5) * 0.6;
		const distance = 26 + Math.random() * 18;
		const x = Math.cos(angle) * distance;
		const y = Math.sin(angle) * distance - 10;
		particle
			.animate(
				[
					{ transform: "translate(-50%, -50%) scale(0.4)", opacity: 1 },
					{
						transform: `translate(calc(-50% + ${x}px), calc(-50% + ${y}px)) scale(1)`,
						opacity: 1,
						offset: 0.55,
					},
					{
						transform: `translate(calc(-50% + ${x * 1.2}px), calc(-50% + ${y * 1.2 + 14}px)) scale(0.6)`,
						opacity: 0,
					},
				],
				{
					duration: 620 + Math.random() * 180,
					easing: "cubic-bezier(0.22, 1, 0.36, 1)",
				},
			)
			.finished.finally(() => particle.remove());
	}
}

// Dock-style: the emoji under the pointer swells and its neighbours lean in.
// Driven by motion values, so moving the mouse re-renders nothing. Touch
// screens never set the pointer position, so they keep a still row.
const EmojiButton = ({
	label,
	emoji,
	count,
	mine,
	pointerX,
	reduceMotion,
	onClick,
}: EmojiButtonProps) => {
	const ref = useRef<HTMLButtonElement>(null);
	const glyphRef = useRef<HTMLSpanElement>(null);
	const distance = useTransform(pointerX, (x) => {
		const box = ref.current?.getBoundingClientRect();
		if (!box || !Number.isFinite(x)) return MAGNIFY_RADIUS;
		return x - (box.left + box.width / 2);
	});
	const target = useTransform(
		distance,
		[-MAGNIFY_RADIUS, 0, MAGNIFY_RADIUS],
		[1, reduceMotion ? 1 : MAGNIFY_PEAK, 1],
	);
	const scale = useSpring(target, { stiffness: 420, damping: 24, mass: 0.35 });
	const lift = useTransform(scale, [1, MAGNIFY_PEAK], [0, -6]);

	const handleClick = () => {
		onClick();
		if (reduceMotion) return;
		const glyph = glyphRef.current;
		if (glyph && typeof glyph.animate === "function") {
			glyph.animate(
				[
					{ transform: "scale(1) rotate(0deg)" },
					{ transform: "scale(0.72, 0.86) rotate(-6deg)", offset: 0.2 },
					{ transform: "scale(1.35) rotate(10deg)", offset: 0.5 },
					{ transform: "scale(0.95) rotate(-3deg)", offset: 0.75 },
					{ transform: "scale(1) rotate(0deg)" },
				],
				{ duration: 520, easing: "cubic-bezier(0.34, 1.56, 0.64, 1)" },
			);
		}
		if (ref.current) burstFrom(ref.current, emoji);
	};

	return (
		<button
			ref={ref}
			type="button"
			className={clsx(
				"relative inline-flex h-10 min-w-0 flex-1 items-center justify-center gap-1 rounded-full px-2 text-ui font-medium tabular-nums select-none transition-colors duration-150 [-webkit-tap-highlight-color:transparent] focus-visible:outline-none focus-visible:shadow-app-ring active:scale-95 motion-reduce:active:scale-100 sm:h-9 sm:flex-none sm:px-2.5",
				mine
					? "bg-app-accent-soft text-app-accent-text"
					: "text-fg-2 [@media(hover:hover)]:hover:bg-app-hover [@media(hover:hover)]:hover:text-fg-1",
			)}
			aria-label={count > 0 ? `${label}, ${count}` : label}
			aria-pressed={mine}
			onClick={handleClick}
		>
			<motion.span
				aria-hidden
				style={{ scale, y: lift }}
				className="inline-block origin-bottom"
			>
				<span
					ref={glyphRef}
					className="inline-block text-xl leading-none font-emoji sm:text-lg"
				>
					{emoji}
				</span>
			</motion.span>
			<AnimatePresence initial={false} mode="popLayout">
				{count > 0 && (
					<motion.span
						key={count}
						aria-hidden
						initial={reduceMotion ? false : { y: 10, opacity: 0 }}
						animate={{ y: 0, opacity: 1 }}
						exit={reduceMotion ? undefined : { y: -10, opacity: 0 }}
						transition={{ type: "spring", stiffness: 520, damping: 30 }}
						className="inline-block min-w-[1ch]"
					>
						{count}
					</motion.span>
				)}
			</AnimatePresence>
		</button>
	);
};

const ReactionDock = ({
	reactionCounts,
	onReact,
}: {
	reactionCounts?: ReadonlyMap<string, { count: number; mine: boolean }>;
	onReact: (emoji: string) => void;
}) => {
	const pointerX = useMotionValue(Number.POSITIVE_INFINITY);
	const reduceMotion = useReducedMotion() ?? false;
	return (
		<fieldset
			aria-label="React"
			onPointerMove={(event) => {
				if (event.pointerType === "mouse") pointerX.set(event.clientX);
			}}
			onPointerLeave={() => pointerX.set(Number.POSITIVE_INFINITY)}
			className="flex gap-0.5 items-center p-1 m-0 w-full min-w-0 rounded-full border shadow-app-xs border-app-line bg-app-surface sm:w-auto"
		>
			{REACTIONS.map((reaction) => {
				const tally = reactionCounts?.get(reaction.emoji);
				return (
					<EmojiButton
						key={reaction.emoji}
						emoji={reaction.emoji}
						label={reaction.label}
						count={tally?.count ?? 0}
						mine={tally?.mine ?? false}
						pointerX={pointerX}
						reduceMotion={reduceMotion}
						onClick={() => onReact(reaction.emoji)}
					/>
				);
			})}
		</fieldset>
	);
};

export const Toolbar = ({
	data,
	onOptimisticComment,
	onCommentSuccess,
	disableComments,
	disableReactions,
	canRecordMedia = false,
	reactionCounts,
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
				emitReaction({ emoji: chosenEmoji, name: "You" });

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
			<motion.div layout className="w-full sm:w-auto">
				<AnimatePresence initial={false} mode="popLayout">
					{commentBoxOpen && canComment ? (
						<motion.div
							layout
							key="comment-box"
							initial={{ opacity: 0, scale: 0.98 }}
							animate={{ opacity: 1, scale: 1 }}
							className="flex flex-wrap gap-2 items-center p-1.5 w-full rounded-xl border shadow-app-md border-app-line bg-app-surface sm:w-[30rem] sm:max-w-full sm:flex-nowrap"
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
								aria-label="Comment"
								className="flex-1 px-2.5 h-10 min-w-0 text-base bg-transparent rounded-lg outline-none basis-full text-fg-1 placeholder:text-fg-3 sm:h-8 sm:text-body sm:basis-auto"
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
								className="flex gap-1.5 items-center ml-auto"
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
									layout="position"
									variant="ghost"
									onClick={() => {
										setCommentBoxOpen(false);
										setComment("");
									}}
								>
									Cancel
								</MotionButton>
								<MotionButton
									layout="position"
									variant="primary"
									disabled={comment.length === 0 || posting}
									onClick={() => {
										handleCommentSubmit();
									}}
								>
									Comment
								</MotionButton>
							</motion.div>
						</motion.div>
					) : (
						<motion.div
							layout
							key="toolbar"
							initial={{ opacity: 0 }}
							animate={{ opacity: 1 }}
							exit={{ opacity: 0 }}
							transition={{ duration: 0.16 }}
							className="flex flex-col gap-2 w-full sm:flex-row sm:flex-wrap sm:items-center sm:justify-end sm:w-auto"
						>
							{canReact && (
								<ReactionDock
									reactionCounts={reactionCounts}
									onReact={handleEmojiClick}
								/>
							)}

							{canComment && (
								<>
									<button
										type="button"
										onClick={handleCommentClick}
										className="flex gap-2 items-center px-3 w-full h-10 text-left rounded-lg border transition-colors text-body border-app-line bg-app-surface text-fg-3 [-webkit-tap-highlight-color:transparent] active:bg-app-sunken focus-visible:outline-none focus-visible:shadow-app-ring sm:hidden"
									>
										<Icon icon={MessageCircle} size={16} className="shrink-0" />
										Add a comment
									</button>
									<MotionButton
										layout="position"
										variant="secondary"
										onClick={handleCommentClick}
										className="hidden sm:inline-flex"
									>
										<Icon
											icon={MessageCircle}
											size={16}
											className="text-fg-3"
										/>
										Comment
										<Kbd className="ml-0.5">C</Kbd>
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
