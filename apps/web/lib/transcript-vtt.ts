import { escapeVttText } from "./developer-transcript-vtt";

const cueTiming =
	/^(\d+:\d+:\d+(?:[.,]\d+)?|\d{2}:\d{2}[.,]\d{3})\s*-->\s*(\d+:\d+:\d+(?:[.,]\d+)?|\d{2}:\d{2}[.,]\d{3})(?:\s+.*)?$/;

export function normalizeTranscriptCueText(text: string): string {
	if (!text.trim()) return "";
	return text.replace(/[^\S\u00a0]+/g, " ").replace(/^ | $/g, "");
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

const parseVttTimestamp = (value: string) => {
	const match = value
		.trim()
		.match(/^(?:(\d{1,3}):)?(\d{2}):(\d{2})[.,](\d{3})$/);
	if (!match) return null;
	const hours = Number(match[1] ?? 0);
	const minutes = Number(match[2]);
	const seconds = Number(match[3]);
	const milliseconds = Number(match[4]);
	if (minutes > 59 || seconds > 59) return null;
	return ((hours * 60 + minutes) * 60 + seconds) * 1000 + milliseconds;
};

const parseVttTimingLine = (line: string) => {
	const match = cueTiming.exec(line);
	if (!match) return null;
	const startMs = parseVttTimestamp(match[1] ?? "");
	const endMs = parseVttTimestamp(match[2] ?? "");
	return startMs !== null && endMs !== null && endMs >= startMs
		? { startMs, endMs }
		: null;
};

function followsEmptyCue(
	line: string,
	label: string | undefined,
	cueId: number | undefined,
) {
	return (
		label !== undefined &&
		cueId !== undefined &&
		cueId < Number.MAX_SAFE_INTEGER &&
		(!line.startsWith("0") || line.length <= label.length) &&
		Number(line) === cueId + 1
	);
}

function* scanCues<T>(
	lines: string[],
	parseTiming: (line: string) => T | null,
) {
	let previousEnd = 0;
	for (let index = 0; index < lines.length; index++) {
		const timing = parseTiming(lines[index]?.trim() ?? "");
		if (!timing) continue;
		const label = index > previousEnd ? lines[index - 1]?.trim() : undefined;
		const numeric = label && /^\d+$/.test(label) ? Number(label) : Number.NaN;
		const cueId = Number.isSafeInteger(numeric) ? numeric : undefined;
		const start = index + 1;
		let end = start;
		while (end < lines.length) {
			const line = lines[end]?.trim();
			if (
				!line ||
				parseTiming(line) ||
				(/^\d+$/.test(line) &&
					(end > start || followsEmptyCue(line, label, cueId)) &&
					parseTiming(lines[end + 1]?.trim() ?? ""))
			)
				break;
			end++;
		}
		if (end > start) yield { index, cueId, timing, start, end };
		previousEnd = end;
		index = end - 1;
	}
}

export function timedVttCues(lines: string[]) {
	return scanCues(lines, parseVttTimingLine);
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
	for (const { cueId, timing, start, end } of scanCues(lines, (line) =>
		cueTiming.exec(line),
	)) {
		if (!timing[1] || !timing[2]) continue;
		const id = cueId !== undefined && !used.has(cueId) ? cueId : -1;
		if (id >= 0) used.add(id);
		cues.push({ id, startTime: timing[1], endTime: timing[2], start, end });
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
