import type React from "react";
import {
	type ReactNode,
	useEffect,
	useRef,
	useState,
	useTransition,
} from "react";
import { toast } from "sonner";
import { AppButton } from "@/components/app-ui/button";

interface CommentInputProps {
	onSubmit?: (content: string) => void | Promise<void>;
	onCancel?: () => void;
	placeholder?: string;
	showCancelButton?: boolean;
	buttonLabel?: ReactNode;
	autoFocus?: boolean;
	disabled?: boolean;
	/** Rendered to the left of the field, e.g. the viewer's avatar. */
	avatar?: ReactNode;
	/** Rendered to the right of the field, e.g. the record buttons. */
	actions?: ReactNode;
	/**
	 * Idles as a single line and only grows (and reveals its submit button) once
	 * it has focus or content. The panel composer uses this so sitting at the top
	 * of the sidebar costs one row; replies keep the always-open form.
	 */
	collapsible?: boolean;
}

const CommentInput: React.FC<CommentInputProps> = ({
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
	const [content, setContent] = useState("");
	const [focused, setFocused] = useState(false);
	const [isSubmitting, startTransition] = useTransition();
	const inputRef = useRef<HTMLTextAreaElement>(null);

	useEffect(() => {
		if (autoFocus && inputRef.current) {
			inputRef.current.focus();
		}
	}, [autoFocus]);

	const expanded = !collapsible || focused || content.length > 0;

	const handleSubmit = () => {
		if (!content.trim() || disabled || isSubmitting || !onSubmit) return;
		startTransition(async () => {
			try {
				await onSubmit(content);
				setContent("");
			} catch {
				toast.error("Couldn't post your comment. Please try again.");
			}
		});
	};

	const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
		if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
			e.preventDefault();
			handleSubmit();
		}
	};

	return (
		<div className="flex items-start space-x-3">
			<div className="flex-1">
				<div className="flex items-start gap-2 p-2 rounded-xl border bg-white border-gray-4 shadow-app-xs transition-[border-color,box-shadow] duration-150 focus-within:border-blue-8 focus-within:ring-[3px] focus-within:ring-blue-3">
					{avatar && <div className="shrink-0">{avatar}</div>}
					<div className="flex-1 min-w-0">
						{/* Two rows even at idle: a one-line sliver reads as a search box,
						    and this field is the sidebar's whole point. Focus grows it to
						    a proper drafting area. */}
						<textarea
							ref={inputRef}
							value={content}
							disabled={disabled || isSubmitting}
							rows={expanded ? 3 : 2}
							onChange={(e) => setContent(e.target.value)}
							onKeyDown={handleKeyDown}
							onFocus={() => setFocused(true)}
							onBlur={() => setFocused(false)}
							placeholder={placeholder || "Leave a comment..."}
							className="pt-0.5 w-full bg-transparent resize-none placeholder:text-fg-3 text-body text-fg-1 focus:outline-none"
						/>
						{expanded && (
							<div className="flex gap-1.5 items-center mt-2">
								<AppButton
									size="sm"
									variant="dark"
									onClick={() => handleSubmit()}
									disabled={!content.trim() || disabled || isSubmitting}
								>
									{buttonLabel}
								</AppButton>
								{showCancelButton && onCancel && (
									<AppButton
										size="sm"
										variant="ghost"
										onClick={onCancel}
										disabled={isSubmitting}
									>
										Cancel
									</AppButton>
								)}
							</div>
						)}
					</div>
					{/* preventDefault on the way down: the field is often focused when
					    one of these is pressed, and a blur first would collapse the row
					    out from under the click. */}
					{actions && (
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
