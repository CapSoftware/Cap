export type TranscriptTextEntry = {
	text: string;
	startTime: number;
	endTime: number;
};

const PARAGRAPH_GAP_SECONDS = 1.75;
const SOFT_PARAGRAPH_CHAR_LIMIT = 500;
const HARD_PARAGRAPH_CHAR_LIMIT = 1200;

const SENTENCE_END =
	/\p{Sentence_Terminal}["'\p{Close_Punctuation}\p{Final_Punctuation}]*$/u;
const DOT_ELLIPSIS = /(?:^|[^.．])[.．]{3}$|[.．]{5}$/u;

function endsSentence(text: string) {
	const ending = SENTENCE_END.exec(text);
	return ending !== null && !DOT_ELLIPSIS.test(text.slice(0, ending.index + 1));
}

/**
 * Joins caption-sized fragments into flowing paragraphs for use in documents.
 * Paragraphs break at sentence boundaries when the speaker pauses, or when a
 * paragraph grows past a comfortable reading length; a hard limit guards
 * against transcripts with no sentence punctuation at all.
 */
export function formatTranscriptAsParagraphs(
	entries: readonly TranscriptTextEntry[],
): string {
	const paragraphs: string[] = [];
	let current = "";
	let previous: TranscriptTextEntry | undefined;

	for (const entry of entries) {
		const text = entry.text.trim();
		if (!text) continue;
		if (previous) {
			const gapSeconds =
				previous.endTime > previous.startTime
					? entry.startTime - previous.endTime
					: 0;
			if (
				current.length >= HARD_PARAGRAPH_CHAR_LIMIT ||
				((gapSeconds >= PARAGRAPH_GAP_SECONDS ||
					current.length >= SOFT_PARAGRAPH_CHAR_LIMIT) &&
					endsSentence(current))
			) {
				paragraphs.push(current);
				current = "";
			}
		}
		current = current ? `${current} ${text}` : text;
		previous = entry;
	}

	if (current) paragraphs.push(current);
	return paragraphs.join("\n\n");
}
