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
const TRAILING_DOTS =
	/(?<![.．…])[.．…]+(?=["'\p{Close_Punctuation}\p{Final_Punctuation}]*$)/u;

function endsSentence(text: string) {
	const match = TRAILING_DOTS.exec(text);
	if (!match) return SENTENCE_END.test(text);
	const dotCount = match[0].replaceAll("…", "...").length;
	const ellipsis = dotCount === 3 || dotCount >= 5;
	return !ellipsis || SENTENCE_END.test(text.slice(0, match.index));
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
