import type React from "react";
import {
	type ReactNode,
	useEffect,
	useId,
	useRef,
	useState,
	useTransition,
} from "react";
import { toast } from "sonner";
import { AppButton } from "@/components/app-ui/button";
import { type useCommentDraft, useCommentEditor } from "./comment-drafts";
import { commentErrorMessage } from "./comment-errors";
import { COMMENT_COUNT_FROM, COMMENT_MAX } from "./utils";

interface CommentInputProps {
	draft?: ReturnType<typeof useCommentDraft>;
	replyId?: string;
	onSubmit?: (content: string) => void | Promise<void>;
	onCancel?: () => void;
	placeholder?: string;
	showCancelButton?: boolean;
	buttonLabel?: ReactNode;
	autoFocus?: boolean;
	disabled?: boolean;
	/** Rendered to the left of the field, e.g. the viewer's avatar. */
	avatar?: ReactNode;
	/** Media buttons: beside the idle field, then at the start of the footer row. */
	actions?: ReactNode;
	/**
	 * Idles as a single line and only grows (and reveals its submit button) once
	 * it has focus or content. The panel composer uses this so sitting at the top
	 * of the sidebar costs one row; replies keep the always-open form.
	 */
	collapsible?: boolean;
}

const CommentInput: React.FC<CommentInputProps> = ({
	draft,
	replyId,
	onSubmit,
	onCancel,
	placeholder,
	showCancelButton = false,
	buttonLabel = "Reply",
	autoFocus = false,
	disabled,
	avatar,
	actions,
	collapsible = false,
}) => {
	const composer = useCommentEditor();
	const replies = composer?.replies;
	const [localContent, setLocalContent] = useState(
		() => (replyId && replies?.current.get(replyId)) || "",
	);
	const content = draft?.content ?? localContent;
	const setContent = (value: string) => {
		if (draft) draft.setContent(value);
		else setLocalContent(value);
		if (replyId && replies) {
			if (value) replies.current.set(replyId, value);
			else replies.current.delete(replyId);
		}
	};
	const [focused, setFocused] = useState(false);
	const [submittingHere, startTransition] = useTransition();
	const isSubmitting =
		submittingHere || Boolean(replyId && composer?.pendingReplies.has(replyId));
	const inputRef = useRef<HTMLTextAreaElement>(null);
	const countId = useId();

	useEffect(() => {
		if (autoFocus && inputRef.current) {
			inputRef.current.focus();
		}
	}, [autoFocus]);

	const expanded = !collapsible || focused || content.length > 0;

	const handleSubmit = () => {
		if (!content.trim() || disabled || isSubmitting || !onSubmit) return;
		if (replyId) composer?.setReplyPending(replyId, true);
		draft?.setPosting(true);
		startTransition(async () => {
			try {
				await onSubmit(content.trim());
				setContent("");
			} catch (error) {
				toast.error(
					commentErrorMessage(
						error,
						"Couldn't post your comment. Please try again.",
					),
				);
			} finally {
				if (replyId) composer?.setReplyPending(replyId, false);
				draft?.setPosting(false);
			}
		});
	};

	const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
		if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
			e.preventDefault();
			handleSubmit();
			return;
		}
		if (e.key === "Escape" && !e.nativeEvent.isComposing) {
			// A reply box closes; the panel composer just lets go of focus and
			// keeps the draft, the same as the bar under the video.
			if (onCancel && showCancelButton) {
				e.preventDefault();
				e.stopPropagation();
				onCancel();
				return;
			}
			if (content.length > 0) e.stopPropagation();
			inputRef.current?.blur();
		}
	};

	const remaining = COMMENT_MAX - content.length;
	const showCount = remaining <= COMMENT_COUNT_FROM;
	const fieldPrompt = placeholder || "Add a comment";

	return (
		<div className="flex items-start space-x-3">
			<div className="flex-1 min-w-0">
				<div className="flex items-start gap-2 p-2 rounded-xl border bg-app-surface border-app-line-strong shadow-app-xs transition-[border-color,box-shadow] duration-150 focus-within:border-app-accent focus-within:ring-[3px] focus-within:ring-app-accent-soft">
					{avatar && <div className="shrink-0">{avatar}</div>}
					<div className="flex-1 min-w-0">
						{/* Two rows even at idle: a one-line sliver reads as a search box,
						    and this field is the sidebar's whole point. Focus grows it to
						    a proper drafting area. 16px on phones so iOS does not zoom. */}
						<textarea
							ref={inputRef}
							value={content}
							disabled={disabled || isSubmitting}
							rows={expanded ? 3 : 2}
							maxLength={COMMENT_MAX}
							enterKeyHint="send"
							aria-label={fieldPrompt.replace(/…$/, "")}
							aria-describedby={showCount ? countId : undefined}
							onChange={(e) => setContent(e.target.value)}
							onKeyDown={handleKeyDown}
							onFocus={() => setFocused(true)}
							onBlur={() => setFocused(false)}
							placeholder={fieldPrompt}
							className="pt-0.5 w-full text-base bg-transparent resize-none placeholder:text-fg-3 sm:text-body text-fg-1 focus:outline-none"
						/>
						{/* One footer row: media actions on the left, then Cancel and the
						    submit button on the right, in Tab order. preventDefault on the
						    way down keeps the field focused, so a blur cannot collapse the
						    row out from under the click. */}
						{expanded && (
							<div
								className="flex flex-wrap gap-1 items-center mt-2"
								onPointerDown={(event) => event.preventDefault()}
							>
								{actions && (
									<div className="flex items-center gap-0.5 -ml-1">
										{actions}
									</div>
								)}
								<div className="flex gap-1.5 items-center ml-auto">
									{showCount && (
										<span
											id={countId}
											className={
												remaining <= 0
													? "mr-1 tabular-nums text-caption text-app-danger-text"
													: "mr-1 tabular-nums text-caption text-fg-2"
											}
										>
											{remaining}
										</span>
									)}
									{showCancelButton && onCancel && (
										<AppButton
											size="md"
											variant="ghost"
											className="[@media(pointer:coarse)]:h-10"
											onClick={() => {
												setContent("");
												onCancel();
											}}
											disabled={isSubmitting}
										>
											Cancel
										</AppButton>
									)}
									<AppButton
										size="md"
										variant="dark"
										className="[@media(pointer:coarse)]:h-10"
										onClick={() => handleSubmit()}
										disabled={!content.trim() || disabled || isSubmitting}
									>
										{buttonLabel}
									</AppButton>
								</div>
							</div>
						)}
					</div>
					{actions && !expanded && (
						<div
							className="flex shrink-0 items-center gap-0.5"
							onPointerDown={(event) => event.preventDefault()}
						>
							{actions}
						</div>
					)}
				</div>
			</div>
		</div>
	);
};

export default CommentInput;
