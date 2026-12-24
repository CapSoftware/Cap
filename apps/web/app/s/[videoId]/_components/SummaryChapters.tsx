import dynamic from "next/dynamic";
import type { ReactNode } from "react";
import { formatPlayerTime } from "@/lib/player-time";

// Only for a summary that changed after the page was served.
const ReactMarkdown = dynamic(() =>
	import("react-markdown").then((m) => m.default),
);

/** A summary the server already turned into elements, and the text it was. */
export type RenderedSummary = { source: string; content: ReactNode };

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
	renderedSummary?: RenderedSummary | null;
}

const SummaryChapters = ({
	isSummaryDisabled,
	areChaptersDisabled,
	handleSeek,
	aiData,
	aiLoading,
	renderedSummary = null,
}: SummaryChaptersProps) => {
	const hasSummary = !isSummaryDisabled && !!aiData?.summary;
	const hasChapters =
		!areChaptersDisabled &&
		Array.isArray(aiData?.chapters) &&
		aiData.chapters.length > 0;

	if (aiLoading || (!hasSummary && !hasChapters)) return null;

	return (
		<div className="p-4 bg-white rounded-2xl border border-gray-3">
			{hasSummary && (
				<>
					<h3 className="text-lg font-medium">Summary</h3>
					<div className="text-sm prose prose-sm prose-gray max-w-none prose-p:my-2 prose-ul:my-2 prose-li:my-0 prose-strong:text-gray-12">
						{aiData.summary === renderedSummary?.source ? (
							renderedSummary?.content
						) : (
							<ReactMarkdown>{aiData.summary}</ReactMarkdown>
						)}
					</div>
				</>
			)}

			{hasChapters && (
				<div className={hasSummary ? "mt-6" : ""}>
					<h3 className="mb-2 text-lg font-medium">Chapters</h3>
					<div className="divide-y">
						{aiData.chapters?.map((chapter) => (
							<button
								type="button"
								key={chapter.start}
								className="flex items-center w-full p-2 text-left rounded transition-colors hover:bg-gray-3 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-blue-9"
								onClick={() => handleSeek(chapter.start)}
							>
								<span className="w-16 text-xs text-gray-500">
									{formatPlayerTime(chapter.start)}
								</span>
								<span className="ml-2 text-sm">{chapter.title}</span>
							</button>
						))}
					</div>
				</div>
			)}
		</div>
	);
};

export default SummaryChapters;
