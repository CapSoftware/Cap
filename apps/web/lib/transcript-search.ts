import { parseAgentVtt } from "@/lib/agent-api";

export const MAX_TRANSCRIPT_SEARCH_CONTENT_LENGTH = 400_000;
const SNIPPET_CONTEXT_LENGTH = 48;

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

export const normalizeTranscriptSearchQuery = (query: string) =>
	collapseWhitespace(query);

export const transcriptSearchWords = (value: string) =>
	value.toLowerCase().match(/[\p{L}\p{N}]+/gu) ?? [];

export function buildTranscriptSearchDocument(
	vtt: string,
): TranscriptSearchDocument {
	const offsets: number[] = [];
	const starts: number[] = [];
	const parts: string[] = [];
	let length = 0;

	for (const cue of parseAgentVtt(vtt)) {
		const text = collapseWhitespace(cue.text);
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
	const from = Math.max(0, position - SNIPPET_CONTEXT_LENGTH);
	if (from === 0) return 0;
	const space = content.indexOf(" ", from);
	return space === -1 || space >= position ? from : space + 1;
};

const snippetEnd = (content: string, position: number) => {
	const to = Math.min(content.length, position + SNIPPET_CONTEXT_LENGTH);
	if (to === content.length) return to;
	const space = content.lastIndexOf(" ", to);
	return space <= position ? to : space;
};

type FoldedText = { text: string; originalIndex: (index: number) => number };

// Lowercasing can lengthen text (İ becomes two code units) but never shortens
// it, so equal lengths mean every index still lines up with the original.
function foldCase(content: string): FoldedText {
	const lowered = content.toLowerCase();
	if (lowered.length === content.length)
		return { text: lowered, originalIndex: (index) => index };

	const origins: number[] = [];
	let text = "";
	let position = 0;
	for (const character of content) {
		const folded = character.toLowerCase();
		for (let unit = 0; unit < folded.length; unit += 1) origins.push(position);
		text += folded;
		position += character.length;
	}
	origins.push(content.length);
	return {
		text: lowered.length === text.length ? lowered : text,
		originalIndex: (index) => origins[index] ?? content.length,
	};
}

export function findTranscriptMoments(
	document: TranscriptSearchDocument,
	query: string,
	limit: number,
): { moments: TranscriptMoment[]; total: number } {
	const needle = normalizeTranscriptSearchQuery(query).toLowerCase();
	const { content, cues } = document;
	const moments: TranscriptMoment[] = [];
	let total = 0;
	let lastCue = -1;

	if (!needle || cues.offsets.length === 0) return { moments, total };

	const haystack = foldCase(content);

	for (
		let found = haystack.text.indexOf(needle);
		found !== -1;
		found = haystack.text.indexOf(needle, found + needle.length)
	) {
		const position = haystack.originalIndex(found);
		const cue = cueIndexAt(cues.offsets, position);
		if (cue === lastCue) continue;
		lastCue = cue;
		total += 1;
		if (moments.length >= limit) continue;

		const matchEnd = Math.max(
			position + 1,
			haystack.originalIndex(found + needle.length),
		);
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
