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
// extra ones are dropped first.
const compose = (value: string) =>
	value.replace(/(\p{M}{30})\p{M}+/gu, "$1").normalize("NFC");

// Captions and searches are compared in this form. The dot on an i never counts,
// or "ışık" would miss "Işık", which lowercases to "işık".
const fold = (value: string) =>
	compose(value)
		.replace(/[İı]/g, "i")
		.toLowerCase()
		.replace(/ς/g, "σ")
		.normalize("NFD")
		.replace(/(?<=i\p{M}*)\u0307/gu, "")
		.normalize("NFC");

// Folding never makes a caption longer but it can make it shorter, so this finds
// where a folded character was in the caption.
const unfold = (content: string, folded: string) => {
	if (folded.length === content.length) return (index: number) => index;
	const positions: number[] = [];
	for (const { 0: letter, index } of content.matchAll(/\P{M}\p{M}*|\p{M}+/gu)) {
		const length = letter.length > 1 ? fold(letter).length : 1;
		for (let i = 0; i < length; i++) positions.push(index);
	}
	return (index: number) => positions[index] ?? content.length;
};

export const transcriptSearchWords = (value: string) =>
	fold(value).match(/[\p{L}\p{N}]+/gu) ?? [];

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
	const words = fold(query).match(QUERY_WORDS);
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

// With no space to cut at, a cut could leave half an emoji or a loose accent.
const nextWholeCharacter = (content: string, index: number) =>
	index + (content.slice(index).match(/^[\p{Cs}\p{M}]+/u)?.[0].length ?? 0);

const snippetStart = (content: string, position: number) => {
	const from = Math.max(0, position - SNIPPET_LEAD_LENGTH);
	if (from === 0) return 0;
	const space = content.indexOf(" ", from);
	return space === -1 || space >= position
		? nextWholeCharacter(content, from)
		: space + 1;
};

const snippetEnd = (content: string, position: number) => {
	const to = Math.min(content.length, position + SNIPPET_TAIL_LENGTH);
	if (to === content.length) return to;
	const space = content.lastIndexOf(" ", to);
	return space <= position ? nextWholeCharacter(content, to) : space;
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

	const folded = fold(content);
	let positionOf: ReturnType<typeof unfold> | undefined;
	for (const found of folded.matchAll(phrase)) {
		positionOf ??= unfold(content, folded);
		const position = positionOf(found.index);
		const cue = cueIndexAt(cues.offsets, position);
		if (cue === lastCue) continue;
		lastCue = cue;
		total += 1;
		if (moments.length >= limit) continue;

		const matchEnd = positionOf(found.index + found[0].length);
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
