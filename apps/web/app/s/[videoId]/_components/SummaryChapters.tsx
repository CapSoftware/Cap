import ReactMarkdown from "react-markdown";
import { formatPlayerTime } from "@/lib/player-time";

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
		<div className="p-5 bg-white rounded-xl shadow-app-sm">
			{hasSummary && (
				<>
					<h3 className="text-[15px] font-semibold leading-6 tracking-[-0.01em] text-gray-12">
						Summary
					</h3>
					<div className="text-sm prose prose-sm prose-gray max-w-none prose-p:my-2 prose-ul:my-2 prose-li:my-0 prose-strong:text-gray-12">
						<ReactMarkdown>{aiData.summary}</ReactMarkdown>
					</div>
				</>
			)}

			{hasChapters && (
				<div className={hasSummary ? "mt-6" : ""}>
					<h3 className="mb-2 text-[15px] font-semibold leading-6 tracking-[-0.01em] text-gray-12">
						Chapters
					</h3>
					<div className="-mx-2">
						{aiData.chapters?.map((chapter) => (
							<button
								type="button"
								key={chapter.start}
								className="flex items-center px-2 w-full h-9 text-left rounded-lg transition-colors hover:bg-gray-3 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-8"
								onClick={() => handleSeek(chapter.start)}
							>
								<span className="w-14 text-xs font-medium tabular-nums text-blue-11">
									{formatPlayerTime(chapter.start)}
								</span>
								<span className="ml-2 text-sm truncate text-gray-12">
									{chapter.title}
								</span>
							</button>
						))}
					</div>
				</div>
			)}
		</div>
	);
};

export default SummaryChapters;
