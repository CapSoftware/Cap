import { parseAgentVtt } from "@/lib/agent-api";

export const MAX_TRANSCRIPT_SEARCH_CONTENT_LENGTH = 400_000;
// A result is cut to one line, so on a phone a longer lead-in hides the match.
const SNIPPET_LEAD_LENGTH = 24;
const SNIPPET_TAIL_LENGTH = 48;

export type TranscriptSearchCues = { offsets: number[]; starts: number[] };

export type TranscriptSearchDocument = {
	content: string;
	cues: TranscriptSearchCues;
};

export type TranscriptMoment = {
	seconds: number;
	before: string;
	match: string;
	after: string;
};

const collapseWhitespace = (value: string) => value.replace(/\s+/g, " ").trim();

// Composing a letter with thousands of accents on it can take a minute, so the
// extra ones are dropped first. So is the dot that some software leaves on an i
// when it lowercases İ, unless there is another accent above it.
const compose = (value: string) =>
	value
		.replace(/(\p{M}{30})\p{M}+/gu, "$1")
		.replace(/i\u0307(?!\p{M})/gu, "i")
		.normalize("NFC");

// İ is the only letter that gets longer in lowercase, so with it folded to a
// plain i every index still lines up with the original. ı is folded as well, or
// "ışık" would miss "Işık", which lowercases to "işık".
const foldCase = (value: string) => value.replace(/[İı]/g, "i").toLowerCase();

export const transcriptSearchWords = (value: string) =>
	foldCase(compose(value)).match(/[\p{L}\p{N}]+/gu) ?? [];

const WORD = "[\\p{L}\\p{N}][\\p{L}\\p{M}\\p{N}]*";
const SYMBOLS = "\\p{S}#%&*/@§٪";
const NOT_MID_WORD = "(?<![\\p{L}\\p{N}]\\p{M}*(?=[\\p{L}\\p{M}\\p{N}]))";
const NOT_MID_TOKEN = "(?<![\\p{L}\\p{N}](?=[\\p{L}\\p{N}]))";
const IN_NUMBER = "(?<=\\p{N})[,:](?=\\p{N})";
const SYMBOL_IN_WORD = new RegExp(` ?([${SYMBOLS}]) ?`, "u");
const QUERY_WORDS = new RegExp(
	`(?:[${SYMBOLS}] ?|\\.|${IN_NUMBER})?${WORD}(?:['’]${WORD})*(?: ?[${SYMBOLS}](?![\\p{L}\\p{N}]))*`,
	"gu",
);

// Captions are punctuated and searches rarely are, so a phrase matches on its
// words. A symbol typed with a word has to be there too, with or without a space,
// or "can't" would match "can take", "AT&T" would match "at the" and "20 €" any
// 20. Like the token filter, only the last word of a longer phrase may be
// unfinished.
const phrasePattern = (query: string) => {
	const words = foldCase(compose(query)).match(QUERY_WORDS);
	if (!words) return null;
	const phrase = words
		.map((word) =>
			word
				.split(SYMBOL_IN_WORD)
				.filter(Boolean)
				.map((part) =>
					part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&").replace(/['’]/g, "['’]"),
				)
				.join(" ?"),
		)
		.join(`${NOT_MID_WORD}[^\\p{L}\\p{N}]*`);
	const end = transcriptSearchWords(query).length === 1 ? NOT_MID_TOKEN : "";
	return new RegExp(`${NOT_MID_WORD}${phrase}${end}\\p{M}*`, "gu");
};

export function buildTranscriptSearchDocument(
	vtt: string,
): TranscriptSearchDocument {
	const offsets: number[] = [];
	const starts: number[] = [];
	const parts: string[] = [];
	let length = 0;

	for (const cue of parseAgentVtt(vtt)) {
		const text = collapseWhitespace(compose(cue.text));
		if (!text) continue;
		const offset = length === 0 ? 0 : length + 1;
		if (offset + text.length > MAX_TRANSCRIPT_SEARCH_CONTENT_LENGTH) break;
		offsets.push(offset);
		starts.push(Math.floor(cue.startMs / 1_000));
		parts.push(text);
		length = offset + text.length;
	}

	return { content: parts.join(" "), cues: { offsets, starts } };
}

const cueIndexAt = (offsets: number[], position: number) => {
	let low = 0;
	let high = offsets.length - 1;
	while (low < high) {
		const middle = Math.ceil((low + high) / 2);
		if ((offsets[middle] ?? 0) <= position) low = middle;
		else high = middle - 1;
	}
	return low;
};

const snippetStart = (content: string, position: number) => {
	const from = Math.max(0, position - SNIPPET_LEAD_LENGTH);
	if (from === 0) return 0;
	const space = content.indexOf(" ", from);
	return space === -1 || space >= position ? from : space + 1;
};

const snippetEnd = (content: string, position: number) => {
	const to = Math.min(content.length, position + SNIPPET_TAIL_LENGTH);
	if (to === content.length) return to;
	const space = content.lastIndexOf(" ", to);
	return space <= position ? to : space;
};

export function findTranscriptMoments(
	document: TranscriptSearchDocument,
	query: string,
	limit: number,
): { moments: TranscriptMoment[]; total: number } {
	const phrase = phrasePattern(query);
	const { content, cues } = document;
	const moments: TranscriptMoment[] = [];
	let total = 0;
	let lastCue = -1;

	if (!phrase || cues.offsets.length === 0) return { moments, total };

	for (const found of foldCase(content).matchAll(phrase)) {
		const position = found.index;
		const cue = cueIndexAt(cues.offsets, position);
		if (cue === lastCue) continue;
		lastCue = cue;
		total += 1;
		if (moments.length >= limit) continue;

		const matchEnd = position + found[0].length;
		const from = snippetStart(content, position);
		const to = snippetEnd(content, matchEnd);
		moments.push({
			seconds: cues.starts[cue] ?? 0,
			before: `${from > 0 ? "…" : ""}${content.slice(from, position)}`,
			match: content.slice(position, matchEnd),
			after: `${content.slice(matchEnd, to)}${to < content.length ? "…" : ""}`,
		});
	}

	return { moments, total };
}

// A failed query's message holds its SQL and values, here including sealed
// transcripts. What went wrong is in its cause.
export const transcriptSearchFailure = (error: unknown) => {
	const cause = (error instanceof Error && error.cause) || error;
	const reason = cause instanceof AggregateError ? cause.errors[0] : cause;
	return reason instanceof Error ? reason.message : reason;
};
