import { fromMarkdown } from "mdast-util-from-markdown";

export const NOTE_TITLE_COLUMN_CHARS = 255;
export const NOTE_EXCERPT_CHARS = 360;
const EXCERPT_SOURCE_CHARS = 4_000;
const UNTITLED_NOTE = "Untitled note";

const firstCharacters = (value: string, max: number) =>
	Array.from(value).slice(0, max).join("");

export function noteTitle(title: string): string {
	const trimmed = title.replace(/\s+/g, " ").trim();
	return firstCharacters(trimmed || UNTITLED_NOTE, NOTE_TITLE_COLUMN_CHARS);
}

type MarkdownNode = {
	type: string;
	value?: string;
	alt?: string | null;
	children?: MarkdownNode[];
};

function plainText(node: MarkdownNode): string {
	const parts = node.children?.map(plainText) ?? [];
	switch (node.type) {
		case "text":
		case "inlineCode":
			return node.value ?? "";
		case "image":
		case "imageReference":
			return node.alt ?? "";
		case "heading":
		case "code":
			return "";
		case "html":
			return (node.value ?? "").replace(/<!--[\s\S]*?-->|<[^>]*>/g, "");
		case "break":
			return " ";
		case "listItem":
			return `${parts.join(" ").replace(/^\[[ xX]\]\s+/, "")} `;
		case "root":
		case "list":
		case "blockquote":
			return parts.join(" ");
		default:
			return parts.join("");
	}
}

export function noteExcerpt(markdown: string): string {
	const text = plainText(fromMarkdown(markdown.slice(0, EXCERPT_SOURCE_CHARS)))
		.replace(/~~([^~]+)~~/g, "$1")
		.replace(/\s+/g, " ")
		.trim();
	return firstCharacters(text, NOTE_EXCERPT_CHARS);
}
