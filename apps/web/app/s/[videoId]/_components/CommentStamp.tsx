import type { ImageUpload } from "@cap/web-domain";
import { SignedImageUrl } from "@/components/SignedImageUrl";

interface CommentStampsProps {
	comment: {
		id: string;
		timestamp: number | null;
		type: "text" | "emoji";
		content: string;
		authorName?: string | null;
		authorImage?: ImageUpload.ImageUrl | null;
	};
	adjustedPosition: string;
	handleMouseEnter: (id: string) => void;
	handleMouseLeave: () => void;
	onSeek: ((time: number) => void) | undefined;
	hoveredComment: string | null;
}

const CommentStamp: React.FC<CommentStampsProps> = ({
	comment,
	adjustedPosition,
	handleMouseEnter,
	handleMouseLeave,
	onSeek,
	hoveredComment,
}: CommentStampsProps) => {
	return (
		<div
			key={comment.id}
			data-comment-stamp=""
			// On phones the markers crowd into each other and a tap leaves the
			// hover card stuck open; the comments sit right below the player.
			className="absolute z-[50] max-sm:hidden"
			style={{
				left: adjustedPosition,
				transform: "translateX(-50%)",
				bottom: "65px",
			}}
			onMouseEnter={() => handleMouseEnter(comment.id)}
			onMouseLeave={handleMouseLeave}
		>
			<button
				type="button"
				aria-label={
					comment.type === "emoji"
						? `${comment.authorName || "Someone"} reacted ${comment.content}`
						: `Comment from ${comment.authorName || "someone"}`
				}
				onClick={() => {
					if (onSeek && comment.timestamp !== null) {
						onSeek(Number(comment.timestamp));
					}
				}}
				className="flex justify-center items-center rounded-full transition-transform duration-150 cursor-pointer size-6 ease-snap hover:-translate-y-0.5 hover:scale-125 focus-visible:outline-none focus-visible:shadow-app-ring motion-reduce:transform-none"
			>
				{comment.type === "emoji" ? (
					<span className="text-base leading-none font-emoji drop-shadow-[0_2px_4px_rgba(0,0,0,0.55)]">
						{comment.content}
					</span>
				) : (
					<SignedImageUrl
						image={comment.authorImage}
						name={comment.authorName || "Someone"}
						className="size-5 ring-2 ring-white shadow-[0_2px_6px_rgba(0,0,0,0.45)]"
						letterClass="text-[10px]"
					/>
				)}
			</button>

			{hoveredComment === comment.id && (
				<div className="absolute bottom-full left-1/2 z-[50] mb-2 flex min-w-[180px] max-w-[280px] -translate-x-1/2 items-start gap-2 rounded-xl bg-black/80 px-3 py-2 text-white ring-1 ring-white/10 backdrop-blur-md">
					<SignedImageUrl
						image={comment.authorImage}
						name={comment.authorName || "Someone"}
						className="mt-0.5 size-5 shrink-0"
						letterClass="text-[10px]"
					/>
					<div className="flex-1 min-w-0">
						<div className="font-medium truncate text-caption">
							{comment.authorName || "Anonymous"}
						</div>
						<div
							className={
								comment.type === "emoji"
									? "text-lg leading-6 font-emoji"
									: "text-caption text-white/75 line-clamp-2"
							}
						>
							{comment.content}
						</div>
					</div>
				</div>
			)}
		</div>
	);
};

export default CommentStamp;
