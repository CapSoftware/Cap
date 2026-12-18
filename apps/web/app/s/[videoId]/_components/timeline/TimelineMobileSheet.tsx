"use client";

import * as Dialog from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import {
	AnimatePresence,
	motion,
	useDragControls,
	useReducedMotion,
} from "motion/react";
import { Icon } from "@/components/app-ui/icon";
import { SignedImageUrl } from "@/components/SignedImageUrl";
import type { CommentType } from "../../Share";
import { MediaCommentBody } from "../media-comment/MediaCommentBody";
import { isMediaComment } from "../media-comment/media-comment-types";
import { RelativeTime } from "../RelativeTime";
import { formatTimeAgo } from "../tabs/Activity/utils";
import {
	useTimelineActions,
	useTimelineEnv,
	useTimelineState,
} from "./TimelineProvider";
import { formatClock } from "./timeline-format";
import { type BranchNode, branchComments } from "./timeline-layout";

interface TimelineMobileSheetProps {
	branches: readonly BranchNode<CommentType>[];
	onSeek: (time: number) => void;
}

/**
 * Touch replacement for the hover card. A hover card on a phone is a card that
 * never opens, so below `lg` a tap raises a dismissible bottom sheet instead.
 */
export function TimelineMobileSheet({
	branches,
	onSeek,
}: TimelineMobileSheetProps) {
	const { expandedId } = useTimelineState();
	const { setExpandedId } = useTimelineActions();
	const { compact } = useTimelineEnv();
	const reduceMotion = useReducedMotion() ?? false;
	const dragControls = useDragControls();

	const node =
		compact && expandedId
			? branches.find((branch) => branch.id === expandedId)
			: undefined;
	const comments = node ? branchComments(node) : [];
	const close = () => setExpandedId(null);

	return (
		<AnimatePresence>
			{node && (
				<Dialog.Root
					key="timeline-sheet"
					open
					onOpenChange={(open) => {
						if (!open) close();
					}}
				>
					<Dialog.Portal>
						<Dialog.Overlay asChild>
							<motion.div
								className="fixed inset-0 z-[60] bg-black/30"
								initial={{ opacity: 0 }}
								animate={{ opacity: 1 }}
								exit={{ opacity: 0 }}
								transition={{ duration: reduceMotion ? 0 : 0.16 }}
							/>
						</Dialog.Overlay>

						<Dialog.Content
							asChild
							aria-describedby={undefined}
							onCloseAutoFocus={(event) => {
								event.preventDefault();
								const marker = Array.from(
									document.querySelectorAll<HTMLButtonElement>(
										"[data-timeline-node]",
									),
								).find((button) => button.dataset.commentId === node.id);
								const target =
									marker ??
									document.querySelector<HTMLElement>("[data-timeline-rail]");
								target?.focus({ preventScroll: true });
							}}
						>
							<motion.div
								className="fixed inset-x-0 bottom-0 z-[61] rounded-t-xl border-t border-app-line bg-app-surface pb-[env(safe-area-inset-bottom)] shadow-app-pop"
								initial={reduceMotion ? { opacity: 0 } : { y: "100%" }}
								animate={reduceMotion ? { opacity: 1 } : { y: 0 }}
								exit={reduceMotion ? { opacity: 0 } : { y: "100%" }}
								transition={
									reduceMotion
										? { duration: 0 }
										: { type: "spring", stiffness: 420, damping: 36 }
								}
								drag={reduceMotion ? false : "y"}
								dragControls={dragControls}
								dragListener={false}
								dragConstraints={{ top: 0, bottom: 0 }}
								dragElastic={{ top: 0, bottom: 0.4 }}
								onDragEnd={(_event, info) => {
									if (info.offset.y > 80 || info.velocity.y > 500) close();
								}}
							>
								{!reduceMotion && (
									<div
										className="flex touch-none justify-center pt-2 pb-1 cursor-grab"
										onPointerDown={(event) => dragControls.start(event)}
									>
										<span className="h-1 w-9 rounded-full bg-app-line-strong" />
									</div>
								)}

								<div className="flex items-center justify-between pl-4 pr-2">
									<Dialog.Title className="text-caption font-medium tabular-nums text-fg-2">
										<span className="sr-only">Comments at </span>
										{formatClock(node.t)}
									</Dialog.Title>
									<Dialog.Close
										aria-label="Close comments"
										className="inline-flex size-11 shrink-0 items-center justify-center rounded-full text-fg-2 transition-colors duration-150 hover:bg-app-hover hover:text-fg-1 focus-ring"
									>
										<Icon icon={X} size={16} />
									</Dialog.Close>
								</div>
								<div className="max-h-[60dvh] overflow-y-auto overscroll-contain px-4 pb-4">
									<ul className="flex flex-col gap-3">
										{comments.map((comment) => (
											<li key={comment.id} className="flex gap-2">
												<span className="block overflow-hidden rounded-full size-6 shrink-0">
													<SignedImageUrl
														image={comment.authorImage ?? null}
														name={comment.authorName || "Someone"}
														className="size-full"
														letterClass="text-micro font-medium"
													/>
												</span>
												<div className="min-w-0 flex-1">
													<div className="flex items-center gap-2">
														<span className="truncate text-ui font-medium text-fg-1">
															{comment.authorName || "Someone"}
														</span>
														<span className="shrink-0 text-caption text-fg-2">
															<RelativeTime
																date={new Date(comment.createdAt)}
																format={formatTimeAgo}
															/>
														</span>
														<button
															type="button"
															onClick={() => {
																onSeek(comment.timestamp ?? node.t);
																close();
															}}
															className="hit ml-auto inline-flex h-5 shrink-0 items-center rounded-md bg-app-accent-soft px-1.5 text-caption font-medium tabular-nums text-app-accent-text transition-colors duration-150 hover:bg-blue-4 focus-ring"
														>
															{formatClock(comment.timestamp ?? node.t)}
														</button>
													</div>
													{isMediaComment(comment) ? (
														<div className="pt-1">
															<MediaCommentBody comment={comment} />
														</div>
													) : (
														<p className="whitespace-pre-wrap break-words pt-0.5 text-body text-fg-1">
															{comment.content}
														</p>
													)}
												</div>
											</li>
										))}
									</ul>
								</div>
							</motion.div>
						</Dialog.Content>
					</Dialog.Portal>
				</Dialog.Root>
			)}
		</AnimatePresence>
	);
}
