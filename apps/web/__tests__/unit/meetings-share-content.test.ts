import { describe, expect, it } from "vitest";
import { meetingShareDocumentIdSchema } from "@/lib/meetings/schemas";
import {
	NOTE_EXCERPT_CHARS,
	NOTE_TITLE_COLUMN_CHARS,
	noteExcerpt,
	noteTitle,
	transferredNoteDocumentId,
} from "@/lib/meetings/share-content";

describe("note title", () => {
	it("keeps a title as written, on one line", () => {
		expect(noteTitle("  Weekly\n sync  ")).toBe("Weekly sync");
	});

	it("names a note that has no title", () => {
		expect(noteTitle(" \n ")).toBe("Untitled note");
	});

	it("fits the title column without splitting a character", () => {
		const title = noteTitle("🎥".repeat(300));

		expect(Array.from(title)).toHaveLength(NOTE_TITLE_COLUMN_CHARS);
		expect(title.endsWith("🎥")).toBe(true);
	});
});

describe("note excerpt", () => {
	it("reads as plain text", () => {
		const markdown = [
			"## Summary",
			"",
			"We ship **export** on _Monday_.",
			"",
			"---",
			"- [ ] Email the [list](https://example.com/list)",
			"- [x] Fix `scrub` bug",
			"1. Call Juno",
			"> Agreed by all",
			"![chart](https://example.com/chart.png)",
		].join("\n");

		expect(noteExcerpt(markdown)).toBe(
			"We ship export on Monday. Email the list Fix scrub bug Call Juno Agreed by all chart",
		);
	});

	it("leaves out code blocks and markup", () => {
		expect(
			noteExcerpt(
				'Before\n```ts\nconst key = "value";\n```\nAfter <script>alert(1)</script><b>bold</b>',
			),
		).toBe("Before After alert(1)bold");
	});

	it("leaves out a code block that runs past what is read", () => {
		const markdown = `Before\n\`\`\`ts\n${"secret();\n".repeat(1_000)}\`\`\``;

		expect(noteExcerpt(markdown)).toBe("Before");
	});

	it.each([
		["four backticks around three", "````md\n```ts\nsecret()\n```\n````"],
		["tildes", "~~~\nsecret()\n~~~"],
		["a quote", "> ```\n> secret()\n> ```"],
		["a list item", "- ```ts\n  secret()\n  ```"],
		["lines that look like a list", "```diff\n- secret()\n> secret()\n```"],
		["an indented end", "```\nsecret()\n  ```"],
	])("leaves out a code block with %s", (_name, block) => {
		expect(noteExcerpt(`Before\n${block}\nCall Juno.`)).toBe(
			"Before Call Juno.",
		);
	});

	it.each([
		["-```js", "-```js Call Juno."],
		["1.~~~", "1.~~~ Call Juno."],
	])("keeps text that starts with %s", (start, expected) => {
		expect(noteExcerpt(`${start}\nCall Juno.`)).toBe(expected);
	});

	it("keeps the text after a quote that ends inside its code block", () => {
		expect(noteExcerpt("> ```\n> secret()\nCall Juno.")).toBe("Call Juno.");
	});

	it("keeps the text after backticks inside a line", () => {
		expect(noteExcerpt("Use ``` to open a block.\nCall Juno.")).toBe(
			"Use ``` to open a block. Call Juno.",
		);
		expect(noteExcerpt("```one``` line\nCall Juno.")).toBe(
			"one line Call Juno.",
		);
	});

	it("is empty for a note with only headings", () => {
		expect(noteExcerpt("# Title\n\n## Section")).toBe("");
	});

	it.each(["<", "["])("reads only the start of a long run of %s", (mark) => {
		const long = `Ship on Monday ${mark.repeat(100_000)}`;

		expect(noteExcerpt(long)).toBe(noteExcerpt(long.slice(0, 4_000)));
	});

	it("stops at the card length without splitting a character", () => {
		const excerpt = noteExcerpt("🙂".repeat(500));

		expect(Array.from(excerpt)).toHaveLength(NOTE_EXCERPT_CHARS);
	});
});

describe("note document id after a transfer", () => {
	it("is a valid document id that belongs to that cap alone", () => {
		const id = transferredNoteDocumentId("0123456789abcde");

		expect(id).toBe("transferred-0123456789abcde");
		expect(meetingShareDocumentIdSchema.safeParse(id).success).toBe(true);
		expect(transferredNoteDocumentId("edcba9876543210")).not.toBe(id);
	});
});
