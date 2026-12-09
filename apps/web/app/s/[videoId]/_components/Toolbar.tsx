// type-only on purpose: a value import of @cap/web-domain drags the whole
// effect runtime (~250 KB gz) into the share page's entry chunk. The branded
// ids carry no constraints, so plain casts replace `.make()` losslessly.
import type { Comment, Video } from "@cap/web-domain";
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
import {
	type ReactNode,
	startTransition,
	useEffect,
	useId,
	useImperativeHandle,
	useRef,
	useState,
} from "react";
import { toast } from "sonner";
import { newComment } from "@/actions/videos/new-comment";
import { useCurrentUser } from "@/app/Layout/AuthContext";
import { AppButton } from "@/components/app-ui/button";
import { Icon } from "@/components/app-ui/icon";
import { Kbd } from "@/components/app-ui/kbd";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import type { CommentType } from "../Share";
import type { VideoData } from "../types";
import { AuthOverlay } from "./AuthOverlayLazy";
import { RecordActionButtons } from "./media-comment/record-actions";
import { emitReaction } from "./reactions/reaction-bus";
import { ComposerTime } from "./tabs/Activity/ActivityComposer";
import {
	useCommentDraft,
	useCommentEditor,
} from "./tabs/Activity/comment-drafts";
import {
	CommentRateLimitedError,
	commentErrorMessage,
	isCommentRateLimitedResult,
} from "./tabs/Activity/comment-errors";
import { COMMENT_COUNT_FROM, COMMENT_MAX } from "./tabs/Activity/utils";
import type { RecordIntentKind } from "./timeline/TimelineComposer";
import { handleEmojiReaction, REACTIONS } from "./toolbar-reactions";

// Capture and upload code stays out of the page bundle until someone records.
const RecorderSurface = dynamic(
	() => import("./timeline/recording/RecorderSurface"),
	{ ssr: false },
);

// million-ignore
interface ToolbarProps {
	onViewComment?: (id: string) => void;
	data: VideoData;
	onOptimisticComment?: (comment: CommentType) => void;
	onCommentSuccess?: (comment: CommentType) => void;
	disableComments?: boolean;
	disableReactions?: boolean;
	/** Owner is on Pro and the viewer is signed in; uploads re-check server-side. */
	canRecordMedia?: boolean;
	reactionCounts?: ReadonlyMap<string, { count: number; mine: boolean }>;
	/**
	 * States only the page knows about (a live recording, a failed upload):
	 * there is no playhead to react at yet.
	 */
	mediaUnavailable?: boolean;
}

interface EmojiButtonProps {
	label: string;
	emoji: string;
	count: number;
	mine: boolean;
	pointerX: MotionValue<number>;
	reduceMotion: boolean;
	onClick: (origin: DOMRect) => void;
}

type PendingAction =
	| { kind: "react"; emoji: string; t: number | null }
	| { kind: "comment" };

const MAGNIFY_RADIUS = 80;
const MAGNIFY_PEAK = 1.3;
// Repeat taps on one emoji are part of the fun, but a burst should not fill
// the comment list with identical rows.
const REACTION_REPEAT_MS = 400;
// Signing in ends with a refresh that brings the user back a moment after the
// dialog closes; an action is only replayed if the user arrives within this.
const PENDING_GRACE_MS = 20_000;
// Signing in with a provider leaves the page, so a reaction tapped while
// signed out waits in session storage for the round trip.
const PENDING_REACTION_MAX_AGE_MS = 600_000;
const UNAVAILABLE_HINT = "Reactions and comments open once the video plays";
const REACT_AUTH_SUBTITLE = "Your reaction posts as soon as you're in.";

const compactCount = new Intl.NumberFormat(undefined, {
	notation: "compact",
	maximumFractionDigits: 1,
});

type Viewer = NonNullable<ReturnType<typeof useCurrentUser>>;

export type ReactionTally = ReadonlyMap<
	string,
	{ count: number; mine: boolean }
>;

const reactionAriaLabel = (label: string, count: number, mine: boolean) => {
	if (count <= 0) return label;
	const tally = `${label}, ${count} ${count === 1 ? "reaction" : "reactions"}`;
	return mine ? `${tally}, including yours` : tally;
};

const pendingReactionKey = (videoId: string) =>
	`cap:pending-reaction:${videoId}`;

export function savePendingReaction(
	videoId: string,
	emoji: string,
	t: number | null,
) {
	try {
		sessionStorage.setItem(
			pendingReactionKey(videoId),
			JSON.stringify({ emoji, t, at: Date.now() }),
		);
	} catch {
		// Blocked storage only loses the replay; signing in still works.
	}
}

function clearPendingReaction(videoId: string) {
	try {
		sessionStorage.removeItem(pendingReactionKey(videoId));
	} catch {
		// Nothing was stored if storage is blocked.
	}
}

/** Reads and forgets the reaction a signed-out tap left behind. */
export function takePendingReaction(
	videoId: string,
): { emoji: string; t: number | null } | null {
	try {
		const key = pendingReactionKey(videoId);
		const raw = sessionStorage.getItem(key);
		if (raw === null) return null;
		sessionStorage.removeItem(key);
		const saved: unknown = JSON.parse(raw);
		if (typeof saved !== "object" || saved === null) return null;
		const { emoji, t, at } = saved as Record<string, unknown>;
		if (typeof at !== "number" || Date.now() - at > PENDING_REACTION_MAX_AGE_MS)
			return null;
		const reaction = REACTIONS.find((item) => item.emoji === emoji);
		if (!reaction) return null;
		return {
			emoji: reaction.emoji,
			t: typeof t === "number" && Number.isFinite(t) && t >= 0 ? t : null,
		};
	} catch {
		return null;
	}
}

export interface PostReactionOptions {
	emoji: string;
	/** Where in the video it lands; null for screenshots. */
	t: number | null;
	user: Viewer;
	videoId: Video.VideoId;
	/** The button it came from, so the float launches from there. */
	origin?: DOMRect;
	onOptimisticComment?: (comment: CommentType) => void;
	onCommentSuccess?: (comment: CommentType) => void;
}

export async function postReaction(options: PostReactionOptions) {
	const {
		emoji,
		t,
		user,
		videoId,
		origin,
		onOptimisticComment,
		onCommentSuccess,
	} = options;
	const optimisticComment: CommentType = {
		id: `temp-${Date.now()}` as Comment.CommentId,
		authorId: user.id,
		authorName: user.name,
		authorImage: user.imageUrl,
		content: emoji,
		createdAt: new Date(),
		videoId,
		parentCommentId: "" as Comment.CommentId,
		type: "emoji",
		timestamp: t,
		updatedAt: new Date(),
		mediaKey: null,
		mediaDuration: null,
		mediaMeta: null,
		sending: true,
	};

	onOptimisticComment?.(optimisticComment);
	emitReaction({
		emoji,
		name: "You",
		originX: origin ? origin.left + origin.width / 2 : undefined,
	});

	try {
		const newCommentData = await newComment({
			content: emoji,
			videoId,
			authorImage: user.imageUrl,
			parentCommentId: "" as Comment.CommentId,
			type: "emoji",
			timestamp: t,
		});
		if (isCommentRateLimitedResult(newCommentData))
			throw new CommentRateLimitedError();
		startTransition(() => {
			onCommentSuccess?.(newCommentData);
		});
	} catch (error) {
		console.error("Error posting comment:", error);
		// Retry posts at the moment of the original tap, not wherever the
		// playhead has moved since.
		toast.error(commentErrorMessage(error, "Couldn't add your reaction."), {
			action: {
				label: "Retry",
				onClick: () => void postReaction({ ...options, origin: undefined }),
			},
		});
	}
}

// Single-key shortcuts only fire while watching: nothing focused, or focus on
// the player or this bar. Menus, dialogs and fields keep their own keys.
function shortcutAllowed(event: KeyboardEvent) {
	if (event.repeat || event.defaultPrevented) return false;
	if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey)
		return false;
	const target = event.target;
	if (
		target instanceof HTMLInputElement ||
		target instanceof HTMLTextAreaElement ||
		target instanceof HTMLSelectElement ||
		(target instanceof HTMLElement &&
			(target.isContentEditable ||
				target.closest(
					'[role="combobox"],[role="listbox"],[role="menu"],[contenteditable]',
				)))
	) {
		return false;
	}
	if (
		document.querySelector(
			'[role="dialog"][data-state="open"],[role="alertdialog"],[role="menu"]',
		)
	) {
		return false;
	}
	const active = document.activeElement;
	return (
		!active ||
		active === document.body ||
		active.closest(
			'[data-slot="media-player"],[data-share-stage],[data-share-toolbar]',
		) !== null
	);
}

function burstFrom(button: HTMLElement, emoji: string) {
	if (typeof button.animate !== "function") return;
	const count = 8;
	for (let i = 0; i < count; i++) {
		const particle = document.createElement("span");
		particle.textContent = emoji;
		particle.setAttribute("aria-hidden", "true");
		particle.className =
			"pointer-events-none absolute left-1/2 top-1/2 z-10 text-base leading-none font-emoji";
		button.appendChild(particle);
		const angle = (Math.PI * 2 * i) / count + (Math.random() - 0.5) * 0.5;
		const distance = 30 + Math.random() * 20;
		const x = Math.cos(angle) * distance;
		const y = Math.sin(angle) * distance - 12;
		particle
			.animate(
				[
					{ transform: "translate(-50%, -50%) scale(0.3)", opacity: 1 },
					{
						transform: `translate(calc(-50% + ${x}px), calc(-50% + ${y}px)) scale(1)`,
						opacity: 1,
						offset: 0.5,
					},
					{
						transform: `translate(calc(-50% + ${x * 1.25}px), calc(-50% + ${y * 1.25 + 18}px)) scale(0.5)`,
						opacity: 0,
					},
				],
				{
					duration: 640 + Math.random() * 200,
					easing: "cubic-bezier(0.22, 1, 0.36, 1)",
				},
			)
			.finished.finally(() => particle.remove());
	}
}

// Touch screens never move the pointer value, so they keep a still row.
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
	const scale = useSpring(target, { stiffness: 460, damping: 26, mass: 0.35 });

	const handleClick = () => {
		const box = ref.current?.getBoundingClientRect();
		if (box) onClick(box);
		if (reduceMotion) return;
		const glyph = glyphRef.current;
		if (glyph && typeof glyph.animate === "function") {
			glyph.animate(
				[
					{ transform: "scale(1) rotate(0deg)" },
					{ transform: "scale(1.15, 0.7) translateY(4px)", offset: 0.18 },
					{
						transform: "scale(0.85, 1.3) translateY(-10px) rotate(-8deg)",
						offset: 0.42,
					},
					{ transform: "scale(1.08) rotate(6deg)", offset: 0.7 },
					{ transform: "scale(1) rotate(0deg)" },
				],
				{ duration: 560, easing: "cubic-bezier(0.34, 1.56, 0.64, 1)" },
			);
		}
		if (ref.current) burstFrom(ref.current, emoji);
	};

	return (
		<button
			ref={ref}
			type="button"
			className="group/emoji relative inline-flex size-10 min-w-0 sm:shrink-0 items-center justify-center rounded-full select-none [-webkit-tap-highlight-color:transparent] focus-visible:outline-none focus-visible:shadow-app-ring disabled:cursor-not-allowed disabled:opacity-40 sm:size-11"
			aria-label={reactionAriaLabel(label, count, mine)}
			onClick={handleClick}
		>
			<span
				aria-hidden
				className={clsx(
					"absolute inset-1 rounded-full transition-[background-color,filter] duration-150",
					mine
						? "bg-app-accent-soft group-active/emoji:brightness-95"
						: "[@media(hover:hover)]:group-hover/emoji:bg-app-hover group-active/emoji:bg-app-press",
				)}
			/>
			<motion.span
				aria-hidden
				style={{ scale }}
				className={clsx(
					"relative inline-block origin-bottom",
					count > 9 ? "mt-1" : count > 0 && "max-[389px]:mt-1",
				)}
			>
				<span
					ref={glyphRef}
					className="inline-block text-[22px] leading-none font-emoji transition-transform duration-100 ease-snap motion-safe:group-active/emoji:scale-90 sm:text-[24px]"
				>
					{emoji}
				</span>
			</motion.span>
			<span
				aria-hidden
				className="pointer-events-none absolute bottom-full left-1/2 z-20 mb-0.5 -translate-x-1/2 translate-y-1 whitespace-nowrap rounded-md bg-gray-12 px-1.5 py-0.5 text-micro font-medium text-gray-1 opacity-0 transition duration-150 ease-snap group-focus-visible/emoji:translate-y-0 group-focus-visible/emoji:opacity-100 [@media(hover:hover)]:group-hover/emoji:translate-y-0 [@media(hover:hover)]:group-hover/emoji:opacity-100 group-disabled/emoji:hidden max-sm:hidden"
			>
				{label}
			</span>
			<AnimatePresence initial={false}>
				{count > 0 && (
					<motion.span
						key={count}
						aria-hidden
						initial={reduceMotion ? false : { scale: 1.6, opacity: 0 }}
						animate={{ scale: 1, opacity: 1 }}
						exit={{ opacity: 0, transition: { duration: 0.08 } }}
						transition={{ type: "spring", stiffness: 600, damping: 22 }}
						className={clsx(
							"pointer-events-none absolute z-10 flex h-[18px] min-w-[18px] items-center justify-center rounded-full px-1 text-[11px] leading-none font-semibold tabular-nums max-sm:h-4 max-sm:min-w-4 max-sm:px-0.5 max-sm:text-[10px]",
							count > 9
								? "inset-x-0 -top-1.5 mx-auto w-fit"
								: "left-[calc(50%+6px)] top-0 max-[389px]:inset-x-0 max-[389px]:-top-1.5 max-[389px]:mx-auto max-[389px]:w-fit",
							mine
								? "bg-app-accent-fill text-white ring-2 ring-app-surface"
								: "bg-app-surface text-fg-2 ring-1 ring-app-line",
						)}
					>
						{compactCount.format(count)}
					</motion.span>
				)}
			</AnimatePresence>
		</button>
	);
};

const PILL_CLASS =
	"flex items-center p-1 m-0 min-w-0 rounded-full shadow-app-sm bg-app-surface max-[359px]:p-0 sm:p-1.5";

const ReactionBar = ({
	reactionCounts,
	onReact,
	disabled,
	children,
}: {
	reactionCounts?: ReactionTally;
	onReact?: (emoji: string, origin: DOMRect) => void;
	disabled: boolean;
	children?: ReactNode;
}) => {
	const pointerX = useMotionValue(Number.POSITIVE_INFINITY);
	const reduceMotion = useReducedMotion() ?? false;
	const hintId = useId();

	// Comment on its own is not a group of reactions; it is just a button.
	if (!onReact) {
		return (
			<div
				className={clsx(PILL_CLASS, disabled && "opacity-60")}
				title={disabled ? UNAVAILABLE_HINT : undefined}
			>
				{children}
			</div>
		);
	}

	return (
		<fieldset
			aria-label="Reactions"
			aria-describedby={disabled ? hintId : undefined}
			disabled={disabled}
			title={disabled ? UNAVAILABLE_HINT : undefined}
			onPointerMove={(event) => {
				if (event.pointerType === "mouse" && !disabled)
					pointerX.set(event.clientX);
			}}
			onPointerLeave={() => pointerX.set(Number.POSITIVE_INFINITY)}
			className={PILL_CLASS}
		>
			{disabled && (
				<span id={hintId} className="sr-only">
					{UNAVAILABLE_HINT}
				</span>
			)}
			{REACTIONS.map((reaction) => {
				const tally = reactionCounts?.get(reaction.emoji);
				return (
					<EmojiButton
						key={reaction.id}
						emoji={reaction.emoji}
						label={reaction.label}
						count={tally?.count ?? 0}
						mine={tally?.mine ?? false}
						pointerX={pointerX}
						reduceMotion={reduceMotion}
						onClick={(origin) => onReact(reaction.emoji, origin)}
					/>
				);
			})}
			{children && (
				<span
					aria-hidden
					className="mx-1 w-px h-6 shrink-0 bg-app-line max-[359px]:mx-0.5 sm:mx-1.5"
				/>
			)}
			{children}
		</fieldset>
	);
};

/**
 * Emoji only, at control-bar size, for rows that already have their own
 * comment affordance.
 */
export function CompactReactionBar({
	onReact,
	reactionCounts,
	disabled = false,
	className,
}: {
	onReact: (emoji: string, origin?: DOMRect) => void;
	reactionCounts?: ReactionTally;
	disabled?: boolean;
	className?: string;
}) {
	return (
		<fieldset
			aria-label="Reactions"
			disabled={disabled}
			className={clsx(
				"m-0 flex min-w-0 shrink-0 items-center gap-0.5 border-0 p-0",
				className,
			)}
		>
			{REACTIONS.map((reaction) => {
				const tally = reactionCounts?.get(reaction.emoji);
				const count = tally?.count ?? 0;
				const mine = tally?.mine ?? false;
				return (
					<button
						key={reaction.id}
						type="button"
						title={reaction.label}
						aria-label={reactionAriaLabel(reaction.label, count, mine)}
						onClick={(event) =>
							onReact(
								reaction.emoji,
								event.currentTarget.getBoundingClientRect(),
							)
						}
						className={clsx(
							"group/react relative inline-flex size-8 shrink-0 items-center justify-center rounded-full select-none transition-colors duration-150 ease-snap [-webkit-tap-highlight-color:transparent] focus-visible:outline-none focus-visible:shadow-app-ring disabled:cursor-not-allowed disabled:opacity-40 [@media(pointer:coarse)]:size-10",
							mine
								? "bg-app-accent-soft"
								: "[@media(hover:hover)]:hover:bg-app-hover active:bg-app-press",
						)}
					>
						<span
							aria-hidden
							className="text-[18px] leading-none font-emoji transition-transform duration-100 ease-snap motion-safe:group-active/react:scale-90"
						>
							{reaction.emoji}
						</span>
						{count > 0 && (
							<span
								aria-hidden
								className={clsx(
									"pointer-events-none absolute flex h-4 min-w-[16px] items-center justify-center rounded-full px-1 text-[11px] leading-none font-semibold tabular-nums",
									count > 9
										? "inset-x-0 -top-2 mx-auto w-fit"
										: "-top-1 left-[calc(50%+4px)]",
									mine
										? "bg-app-accent-fill text-white ring-2 ring-app-surface"
										: "bg-app-surface text-fg-2 ring-1 ring-app-line",
								)}
							>
								{compactCount.format(count)}
							</span>
						)}
					</button>
				);
			})}
		</fieldset>
	);
}

const currentPlayhead = (isScreenshot: boolean | null | undefined) => {
	if (isScreenshot) return null;
	const videoElement = document.querySelector("video");
	return videoElement?.currentTime || 0;
};

const pauseVideo = () => {
	document.querySelector("video")?.pause();
};

export const Toolbar = ({
	data,
	onViewComment,
	onOptimisticComment,
	onCommentSuccess,
	disableComments,
	disableReactions,
	canRecordMedia = false,
	reactionCounts,
	mediaUnavailable = false,
}: ToolbarProps) => {
	const user = useCurrentUser();
	const composer = useCommentEditor();
	const [localOpen, setLocalOpen] = useState(false);
	const commentBoxOpen = composer
		? composer.editor?.kind === "comment"
		: localOpen;
	const {
		content: comment,
		setContent: setComment,
		posting,
		setPosting,
	} = useCommentDraft();
	const postingRef = useRef(false);
	const [showAuthOverlay, setShowAuthOverlay] = useState(false);
	const [authReason, setAuthReason] = useState<"comment" | "react">("comment");
	const [recordIntent, setRecordIntent] = useState<{
		kind: RecordIntentKind;
		t: number;
	} | null>(null);
	const commentButtonRef = useRef<HTMLButtonElement>(null);
	const commentFieldRef = useRef<HTMLTextAreaElement>(null);
	const restoreFocus = useRef(false);
	const pending = useRef<PendingAction | null>(null);
	const pendingClosedAt = useRef<number | null>(null);
	const lastReactionAt = useRef(new Map<string, number>());
	const countId = useId();
	const canComment = !disableComments;
	const canReact = !disableReactions;
	// Gated or still-pending playback: there is no moment to react at.
	const noMedia =
		mediaUnavailable ||
		data.ownerIsOverShareLimit === true ||
		data.ownerIsOverDurationLimit === true ||
		data.playbackPending === true;
	const trimmed = comment.trim();
	const remaining = COMMENT_MAX - comment.length;

	const requireAuth = (action: PendingAction) => {
		pending.current = action;
		pendingClosedAt.current = null;
		if (action.kind === "react") {
			savePendingReaction(data.id, action.emoji, action.t);
		} else {
			clearPendingReaction(data.id);
			// The dialog hands focus back to whatever held it when it opened;
			// the shortcut opens it from the page, so point that at the button.
			commentButtonRef.current?.focus({ preventScroll: true });
		}
		setAuthReason(action.kind);
		setShowAuthOverlay(true);
	};

	const openCommentBox = () => {
		pauseVideo();
		if (composer) composer.setEditor({ kind: "comment" });
		else setLocalOpen(true);
	};

	const closeCommentBox = (discard: boolean) => {
		restoreFocus.current = true;
		if (composer)
			composer.setEditor((editor) =>
				editor?.kind === "comment" ? null : editor,
			);
		else setLocalOpen(false);
		if (discard) setComment("");
	};

	const startRecording = (kind: RecordIntentKind) => {
		// Anchor to the playhead like a text comment, pause, and fold the box
		// away. The floating recorder takes over from here.
		const t = currentPlayhead(data.isScreenshot) ?? 0;
		pauseVideo();
		closeCommentBox(false);
		setRecordIntent({ kind, t });
	};

	const sendReaction = (
		emoji: string,
		authedUser: Viewer,
		t: number | null,
		origin?: DOMRect,
	) =>
		postReaction({
			emoji,
			t,
			user: authedUser,
			videoId: data.id,
			origin,
			onOptimisticComment,
			onCommentSuccess,
		});

	const handleEmojiClick = (emoji: string, origin?: DOMRect) => {
		if (noMedia) return;
		const t = currentPlayhead(data.isScreenshot);
		handleEmojiReaction({
			emoji,
			canReact,
			user,
			onRequireAuth: () => requireAuth({ kind: "react", emoji, t }),
			onReact: (chosenEmoji, authedUser) => {
				const now = Date.now();
				const last = lastReactionAt.current.get(chosenEmoji) ?? 0;
				if (now - last < REACTION_REPEAT_MS) return;
				lastReactionAt.current.set(chosenEmoji, now);
				return sendReaction(chosenEmoji, authedUser, t, origin);
			},
		});
	};

	// Signing in hands back a user, either after a refresh or a full trip
	// through a provider; finish whatever opened the dialog so the moment in
	// the video is not lost. Read through a ref so only a change of user
	// replays it.
	const replayPending = useRef<(authedUser: Viewer) => void>(() => {});
	replayPending.current = (authedUser) => {
		const stored = takePendingReaction(data.id);
		const action: PendingAction | null =
			pending.current ?? (stored ? { kind: "react", ...stored } : null);
		if (!action) return;
		const closedAt = pending.current ? pendingClosedAt.current : null;
		pending.current = null;
		pendingClosedAt.current = null;
		if (closedAt !== null && Date.now() - closedAt > PENDING_GRACE_MS) return;
		if (action.kind === "react") {
			if (!canReact || noMedia) return;
			lastReactionAt.current.set(action.emoji, Date.now());
			void sendReaction(action.emoji, authedUser, action.t);
		} else if (canComment && !noMedia) {
			openCommentBox();
		}
	};

	useEffect(() => {
		if (user) replayPending.current(user);
	}, [user]);

	useEffect(() => {
		if (!commentBoxOpen) return;
		const field = commentFieldRef.current;
		field?.focus();
		field?.scrollIntoView?.({ block: "nearest" });
	}, [commentBoxOpen]);

	useEffect(() => {
		if (commentBoxOpen || !restoreFocus.current) return;
		restoreFocus.current = false;
		const frame = requestAnimationFrame(() =>
			commentButtonRef.current?.focus({ preventScroll: true }),
		);
		return () => cancelAnimationFrame(frame);
	}, [commentBoxOpen]);

	const handleCommentSubmit = async () => {
		if (!canComment || !trimmed || !user || posting || postingRef.current) {
			return;
		}
		const content = trimmed;
		postingRef.current = true;
		setPosting(true);
		const currentTime = currentPlayhead(data.isScreenshot);
		const optimisticComment: CommentType = {
			id: `temp-${Date.now()}` as Comment.CommentId,
			authorId: user.id,
			authorName: user.name,
			authorImage: user.imageUrl,
			content,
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
				content,
				videoId: data.id,
				authorImage: user.imageUrl,
				parentCommentId: "" as Comment.CommentId,
				type: "text",
				timestamp: currentTime,
			});
			if (isCommentRateLimitedResult(newCommentData))
				throw new CommentRateLimitedError();
			startTransition(() => {
				onCommentSuccess?.(newCommentData);
			});
			closeCommentBox(true);
			// Below lg the comment list sits far under the fold, so say it landed
			// and offer a way to it.
			if (
				onViewComment &&
				typeof window.matchMedia === "function" &&
				!window.matchMedia("(min-width: 1024px)").matches
			) {
				toast.success("Comment posted", {
					action: {
						label: "View",
						onClick: () => onViewComment(newCommentData.id),
					},
				});
			}
		} catch (error) {
			console.error("Error posting comment:", error);
			toast.error(
				commentErrorMessage(
					error,
					"Couldn't post your comment. Please try again.",
				),
			);
		} finally {
			postingRef.current = false;
			setPosting(false);
		}
	};

	const onShortcut = useRef(() => {});
	onShortcut.current = () => {
		if (!user) {
			requireAuth({ kind: "comment" });
			return;
		}
		openCommentBox();
	};

	useEffect(() => {
		if (!canComment || noMedia || commentBoxOpen) return;

		const handleKeyPress = (e: KeyboardEvent) => {
			if (e.key.toLowerCase() !== "c" || !shortcutAllowed(e)) return;
			e.preventDefault();
			onShortcut.current();
		};

		window.addEventListener("keydown", handleKeyPress);
		return () => {
			window.removeEventListener("keydown", handleKeyPress);
		};
	}, [canComment, noMedia, commentBoxOpen]);

	useImperativeHandle(
		canComment && !noMedia ? composer?.setLauncher : null,
		() => ({ open: () => onShortcut.current() }),
		[],
	);

	if (!canComment && !canReact) {
		return null;
	}

	return (
		<>
			<motion.div
				layout
				data-share-toolbar=""
				className="flex justify-center min-w-0 w-full"
			>
				<AnimatePresence initial={false} mode="popLayout">
					{commentBoxOpen && canComment ? (
						<motion.div
							layout
							key="comment-box"
							initial={{ opacity: 0, scale: 0.98 }}
							animate={{ opacity: 1, scale: 1 }}
							className="flex gap-2 items-start p-2 w-full rounded-xl border shadow-app-xs transition-[border-color,box-shadow] duration-150 bg-app-surface border-app-line-strong focus-within:border-app-accent focus-within:ring-[3px] focus-within:ring-app-accent-soft sm:w-[30rem] sm:max-w-full"
						>
							{/* The same composer as the comment rail: avatar, the field,
							    then one footer row with media on the left and Cancel and
							    Comment on the right. */}
							{user && (
								<SignedImageUrl
									image={user.imageUrl}
									name={user.name ?? "You"}
									className="rounded-full size-7 shrink-0 max-sm:hidden"
									letterClass="text-[11px] font-medium"
								/>
							)}
							<div className="flex-1 min-w-0">
								{/* 16px on phones: anything smaller makes iOS zoom the page
								    when the field takes focus. */}
								<textarea
									ref={commentFieldRef}
									rows={1}
									disabled={posting}
									value={comment}
									onChange={(e) => setComment(e.target.value)}
									placeholder="Add a comment"
									aria-label="Comment"
									aria-describedby={
										remaining <= COMMENT_COUNT_FROM ? countId : undefined
									}
									enterKeyHint="send"
									className="block w-full min-h-7 max-h-32 [field-sizing:content] resize-none text-base bg-transparent outline-none text-fg-1 placeholder:text-fg-3 sm:text-body"
									maxLength={COMMENT_MAX}
									onKeyDown={(e) => {
										if (
											e.key === "Enter" &&
											!e.shiftKey &&
											!e.nativeEvent.isComposing
										) {
											e.preventDefault();
											handleCommentSubmit();
										}
										// Escape folds the box but keeps the draft for next time.
										if (
											e.key === "Escape" &&
											!posting &&
											!e.nativeEvent.isComposing
										) {
											e.preventDefault();
											closeCommentBox(false);
										}
									}}
								/>
								{/* preventDefault on the way down: the input is focused, and
								    letting its blur run first would shuffle layout under the
								    click. */}
								<div
									className="flex flex-wrap gap-1 items-center mt-2"
									onPointerDown={(event) => event.preventDefault()}
								>
									{canRecordMedia && (
										<div className="flex items-center gap-0.5 -ml-1">
											<RecordActionButtons
												disabled={posting}
												onSelect={startRecording}
											/>
										</div>
									)}
									<div className="flex gap-1.5 items-center ml-auto">
										{remaining <= COMMENT_COUNT_FROM && (
											<span
												id={countId}
												className={clsx(
													"mr-1 tabular-nums text-caption",
													remaining <= 0 ? "text-app-danger-text" : "text-fg-2",
												)}
											>
												{remaining}
											</span>
										)}
										<AppButton
											size="md"
											variant="ghost"
											className="[@media(pointer:coarse)]:h-10"
											disabled={posting}
											onClick={() => closeCommentBox(true)}
										>
											Cancel
										</AppButton>
										<AppButton
											size="md"
											variant="dark"
											className="[@media(pointer:coarse)]:h-10"
											disabled={!trimmed || posting}
											onClick={() => {
												handleCommentSubmit();
											}}
										>
											Comment
											{!data.isScreenshot && <ComposerTime />}
										</AppButton>
									</div>
								</div>
							</div>
						</motion.div>
					) : (
						<motion.div
							layout
							key="toolbar"
							initial={{ opacity: 0 }}
							animate={{ opacity: 1 }}
							exit={{ opacity: 0 }}
							transition={{ duration: 0.16 }}
							className="flex justify-center min-w-0 max-w-full"
						>
							<ReactionBar
								reactionCounts={reactionCounts}
								onReact={canReact ? handleEmojiClick : undefined}
								disabled={noMedia}
							>
								{canComment && (
									<button
										ref={commentButtonRef}
										type="button"
										onClick={() => onShortcut.current()}
										disabled={noMedia}
										aria-keyshortcuts="c"
										className="inline-flex gap-2 items-center px-3 max-[359px]:px-2 h-10 font-medium rounded-full transition-colors duration-150 shrink-0 text-ui text-fg-1 [-webkit-tap-highlight-color:transparent] hover:bg-app-hover active:bg-app-press focus-visible:outline-none focus-visible:shadow-app-ring disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-transparent sm:h-11 sm:px-4"
									>
										<Icon
											icon={MessageCircle}
											size={16}
											className="text-fg-2"
										/>
										<span className={clsx(canReact && "max-sm:sr-only")}>
											Comment
										</span>
										<Kbd className="max-sm:hidden [@media(hover:none)]:hidden">
											C
										</Kbd>
									</button>
								)}
							</ReactionBar>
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
				reason={authReason}
				subtitle={authReason === "react" ? REACT_AUTH_SUBTITLE : undefined}
				onClose={() => {
					setShowAuthOverlay(false);
					if (!user && pending.current) pendingClosedAt.current = Date.now();
				}}
			/>
		</>
	);
};
