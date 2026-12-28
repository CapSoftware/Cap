import { escapeVttText } from "./developer-transcript-vtt";

const cueTiming =
	/^(\d+:\d+:\d+(?:[.,]\d+)?|\d{2}:\d{2}[.,]\d{3})\s*-->\s*(\d+:\d+:\d+(?:[.,]\d+)?|\d{2}:\d{2}[.,]\d{3})(?:\s+.*)?$/;

export function normalizeTranscriptCueText(text: string): string {
	return text.replace(/\s+/g, " ").trim();
}

export function decodeVttText(text: string): string {
	return text
		.replaceAll("&lt;", "<")
		.replaceAll("&gt;", ">")
		.replaceAll("&nbsp;", "\u00a0")
		.replaceAll("&lrm;", "\u200e")
		.replaceAll("&rlm;", "\u200f")
		.replaceAll("&amp;", "&");
}

export function transcriptCues(lines: string[]) {
	const cues: {
		id: number;
		startTime: string;
		endTime: string;
		start: number;
		end: number;
	}[] = [];
	const used = new Set<number>();
	for (let index = 0; index < lines.length; index++) {
		const timing = cueTiming.exec(lines[index]?.trim() ?? "");
		if (!timing?.[1] || !timing[2]) continue;
		const start = index + 1;
		let end = start;
		while (end < lines.length) {
			const line = lines[end]?.trim();
			if (
				!line ||
				cueTiming.test(line) ||
				(/^\d+$/.test(line) && cueTiming.test(lines[end + 1]?.trim() ?? ""))
			)
				break;
			end++;
		}
		if (end === start) continue;
		const label = lines[index - 1]?.trim() ?? "";
		const numeric = /^\d+$/.test(label) ? Number(label) : Number.NaN;
		const id =
			Number.isSafeInteger(numeric) && !used.has(numeric) ? numeric : -1;
		if (id >= 0) used.add(id);
		cues.push({ id, startTime: timing[1], endTime: timing[2], start, end });
		index = end - 1;
	}

	let next = 1;
	for (const cue of cues) {
		if (cue.id >= 0) continue;
		while (used.has(next)) next++;
		cue.id = next++;
	}
	return cues;
}

export function updateVttEntryText(
	vttContent: string,
	entryId: number,
	newText: string,
): { content: string; updated: boolean } {
	const lines = vttContent.split(/\r?\n/);
	const cue = transcriptCues(lines).find(({ id }) => id === entryId);
	if (!cue) return { content: vttContent, updated: false };

	const payload = escapeVttText(normalizeTranscriptCueText(newText));
	const separator = cueTiming.test(lines[cue.end]?.trim() ?? "") ? "\n" : "";
	lines.splice(cue.start, cue.end - cue.start, payload + separator);
	return { content: lines.join("\n"), updated: true };
}
