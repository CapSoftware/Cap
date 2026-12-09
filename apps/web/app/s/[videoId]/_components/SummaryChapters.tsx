import ReactMarkdown from "react-markdown";
import { formatClock } from "@/lib/player-time";

type AiGenerationStatus =
	| "QUEUED"
	| "PROCESSING"
	| "COMPLETE"
	| "ERROR"
	| "SKIPPED";

interface SummaryChaptersProps {
	isSummaryDisabled: boolean;
	areChaptersDisabled: boolean;
	handleSeek: (time: number) => void;
	aiData: {
		title: string | null;
		summary: string | null;
		chapters:
			| {
					title: string;
					start: number;
			  }[]
			| null;
		aiGenerationStatus: AiGenerationStatus | null;
	};
	aiLoading: boolean;
}

const SummaryChapters = ({
	isSummaryDisabled,
	areChaptersDisabled,
	handleSeek,
	aiData,
	aiLoading,
}: SummaryChaptersProps) => {
	const hasSummary = !isSummaryDisabled && !!aiData?.summary;
	const hasChapters =
		!areChaptersDisabled &&
		Array.isArray(aiData?.chapters) &&
		aiData.chapters.length > 0;

	if (aiLoading || (!hasSummary && !hasChapters)) return null;

	return (
		<div className="flex flex-col gap-6">
			{hasChapters && (
				<section aria-label="Chapters">
					<h2 className="flex gap-1.5 items-baseline mb-3 font-medium text-title-sm text-fg-1">
						Chapters
						<span className="text-ui text-fg-3">{aiData.chapters?.length}</span>
					</h2>
					<div className="flex overflow-x-auto gap-2 p-1 pr-10 -m-1 snap-x scroll-px-1 hide-scroll [scrollbar-width:none] [mask-image:linear-gradient(to_right,#000_calc(100%-48px),transparent)]">
						{aiData.chapters?.map((chapter) => (
							<button
								type="button"
								key={chapter.start}
								className="flex flex-col gap-1 p-3 w-44 text-left rounded-xl border transition-colors duration-150 snap-start shrink-0 border-app-line bg-app-surface hover:bg-app-sunken focus-visible:outline-none focus-visible:shadow-app-ring active:bg-app-press"
								onClick={() => handleSeek(chapter.start)}
							>
								<span className="font-medium tabular-nums text-caption text-app-accent-text">
									{formatClock(chapter.start)}
								</span>
								<span className="font-medium text-ui text-fg-1 line-clamp-2">
									{chapter.title}
								</span>
							</button>
						))}
					</div>
				</section>
			)}

			{hasSummary && (
				<section
					aria-label="Summary"
					className="p-5 rounded-xl border border-app-line bg-app-surface"
				>
					<h2 className="mb-2 font-medium text-title-sm text-fg-1">Summary</h2>
					<div className="max-w-none prose prose-sm text-body text-fg-2 prose-p:my-2 prose-p:text-fg-2 prose-ul:my-2 prose-li:my-0 prose-strong:font-medium prose-strong:text-fg-1">
						<ReactMarkdown>{aiData.summary}</ReactMarkdown>
					</div>
				</section>
			)}
		</div>
	);
};

export default SummaryChapters;
