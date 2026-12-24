export const NOTE_TITLE_COLUMN_CHARS = 255;
export const NOTE_EXCERPT_CHARS = 360;
const EXCERPT_SOURCE_CHARS = 4_000;
const UNTITLED_NOTE = "Untitled note";

export const transferredNoteDocumentId = (videoId: string) =>
	`transferred-${videoId}`;

const firstCharacters = (value: string, max: number) =>
	Array.from(value).slice(0, max).join("");

export function noteTitle(title: string): string {
	const trimmed = title.replace(/\s+/g, " ").trim();
	return firstCharacters(trimmed || UNTITLED_NOTE, NOTE_TITLE_COLUMN_CHARS);
}

function withoutTags(value: string): string {
	let current = value;
	for (;;) {
		const next = current.replace(/<[^>]*>/g, "");
		if (next === current) return next.replace(/[<>]/g, "");
		current = next;
	}
}

// Quote and list marks can stand before a fence.
const LINE_MARKS = /^(?:[ \t]*(?:>|[-*+]|\d{1,9}[.)])(?=[ \t`~]|$))*[ \t]*/;

function outsideCodeBlocks(): (line: string) => boolean {
	let fence = "";
	return (line) => {
		const text = line.replace(LINE_MARKS, "").trimEnd();
		if (fence) {
			const closes =
				text.startsWith(fence) &&
				text === (fence[0] as string).repeat(text.length);
			if (closes) fence = "";
			return false;
		}
		fence =
			/^(?:(`{3,})[^`]*|(~{3,}).*)$/.exec(text)?.slice(1).find(Boolean) ?? "";
		return !fence;
	};
}

export function noteExcerpt(markdown: string): string {
	const text = markdown
		.slice(0, EXCERPT_SOURCE_CHARS)
		.split("\n")
		.filter(outsideCodeBlocks())
		.map((line) => line.trim())
		.filter(
			(line) => line && !/^#{1,6}\s/.test(line) && !/^[-*_]{3,}$/.test(line),
		)
		.map((line) =>
			line
				.replace(/^>+\s*/, "")
				.replace(/^([-*+]|\d+[.)])\s+(\[[ xX]\]\s+)?/, "")
				.replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
				.replace(/[*_~`]+/g, ""),
		)
		.map(withoutTags)
		.join(" ")
		.replace(/\s+/g, " ")
		.trim();
	return firstCharacters(text, NOTE_EXCERPT_CHARS);
}
