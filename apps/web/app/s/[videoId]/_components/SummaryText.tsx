import { lazy, type ReactNode, Suspense } from "react";

const ReactMarkdown = lazy(() => import("react-markdown"));

export type RenderedSummary = { source: string; content: ReactNode };

/** Uses what the server rendered unless the summary has changed since. */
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
