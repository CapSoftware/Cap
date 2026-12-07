import { MessageSquareOff } from "lucide-react";
import type { ReactNode } from "react";
import { Icon } from "@/components/app-ui/icon";

const EmptyState = ({
	commentsDisabled,
	icon,
}: {
	commentsDisabled?: boolean;
	/** Overrides the default glyph; rendered as given. */
	icon?: ReactNode;
}) => (
	<div className="flex flex-col justify-center items-center p-8 h-full text-center animate-in fade-in motion-reduce:animate-none">
		<div className="mb-4 text-fg-3 [&>svg]:size-8">
			{icon ??
				(commentsDisabled ? (
					<Icon icon={MessageSquareOff} size={24} className="size-8" />
				) : (
					<CommentGlyph />
				))}
		</div>
		<div className="space-y-1">
			<h3 className="font-medium text-title-sm text-fg-1">
				{commentsDisabled ? "Comments are off" : "Be the first to comment"}
			</h3>
			<p className="text-ui text-fg-2">
				{commentsDisabled ? (
					"The owner turned off comments for this Cap."
				) : (
					<>
						<span className="[@media(hover:none)]:hidden">
							Press{" "}
							<kbd className="rounded border border-app-line bg-app-sunken px-1 font-sans text-micro text-fg-2">
								C
							</kbd>{" "}
							or use the box below.
						</span>
						<span className="hidden [@media(hover:none)]:inline">
							Add the first one below.
						</span>
					</>
				)}
			</p>
		</div>
	</div>
);

/** Stands in for the list that isn't there yet. Muted: an empty panel should
 * read as an invitation, not as a state that failed to load. */
const CommentGlyph = () => (
	<svg
		viewBox="0 0 32 32"
		className="size-8"
		fill="none"
		stroke="currentColor"
		strokeWidth="1.6"
		strokeLinecap="round"
		strokeLinejoin="round"
		aria-hidden
	>
		<title>No comments yet</title>
		<path d="M5 8.5A2.5 2.5 0 0 1 7.5 6h17A2.5 2.5 0 0 1 27 8.5v11a2.5 2.5 0 0 1-2.5 2.5H14l-6 4.5V22H7.5A2.5 2.5 0 0 1 5 19.5v-11Z" />
		<path d="M11 11.5h10M11 16h6" />
	</svg>
);

export default EmptyState;
