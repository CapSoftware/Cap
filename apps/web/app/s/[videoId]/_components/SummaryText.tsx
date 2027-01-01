import { lazy, type ReactNode, Suspense } from "react";

export const loadMarkdown = () => import("react-markdown");
const ReactMarkdown = lazy(loadMarkdown);

export type RenderedSummary = { source: string; content: ReactNode };

export function SummaryText({
	text,
	rendered,
}: {
	text?: string | null;
	rendered?: RenderedSummary | null;
}) {
	if (rendered && text === rendered.source) return rendered.content;
	return (
		<Suspense>
			<ReactMarkdown>{text}</ReactMarkdown>
		</Suspense>
	);
}
