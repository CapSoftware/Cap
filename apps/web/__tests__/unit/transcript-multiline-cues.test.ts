import { describe, expect, it } from "vitest";
import { parseTranscriptVTT } from "@/app/s/[videoId]/_components/utils/parse-transcript-vtt";
import { updateVttEntryText } from "@/lib/transcript-vtt";

describe("share transcript multi-line cues", () => {
	it("keeps every text line of a cue", () => {
		const vtt =
			"WEBVTT\n\n1\n00:00:01.000 --> 00:00:03.000\nHola a todos,\nbienvenidos a Cap.\n\n2\n00:00:03.000 --> 00:00:04.000\nSiguiente\n";

		expect(parseTranscriptVTT(vtt)).toEqual([
			{
				id: 1,
				text: "Hola a todos, bienvenidos a Cap.",
				timestamp: "00:01",
				startTime: 1,
				endTime: 3,
			},
			{
				id: 2,
				text: "Siguiente",
				timestamp: "00:03",
				startTime: 3,
				endTime: 4,
			},
		]);
	});

	it("keeps the last cue's lines when the file has no trailing newline", () => {
		const vtt =
			"WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.000\nFirst line\nsecond line";

		expect(parseTranscriptVTT(vtt)).toMatchObject([
			{ id: 1, text: "First line second line" },
		]);
	});

	it("reads CRLF files the same way", () => {
		const vtt =
			"WEBVTT\r\n\r\n1\r\n00:00:01.000 --> 00:00:02.000\r\nFirst line\r\nsecond line\r\n";

		expect(parseTranscriptVTT(vtt)).toMatchObject([
			{ id: 1, text: "First line second line" },
		]);
	});

	it("keeps a number on its own line as caption text", () => {
		const vtt =
			"WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.000\nThe year is\n2026\n\n2\n00:00:03.000 --> 00:00:04.000\nNext\n";

		expect(parseTranscriptVTT(vtt)).toMatchObject([
			{ id: 1, text: "The year is 2026" },
			{ id: 2, text: "Next" },
		]);
	});

	it("starts the next cue at its identifier when cues have no blank separator", () => {
		const vtt =
			"WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.000\nHello\n2\n00:00:03.000 --> 00:00:04.000\nWorld\n";

		expect(parseTranscriptVTT(vtt)).toMatchObject([
			{ id: 1, startTime: 1, text: "Hello" },
			{ id: 2, startTime: 3, text: "World" },
		]);
	});

	it("reloads an edited multi-line cue as the saved single line", () => {
		const original =
			"WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.000\nFirst line\nsecond line\n\n2\n00:00:03.000 --> 00:00:04.000\nNext\n";
		const saved = updateVttEntryText(original, 1, "Corrected caption");

		expect(saved.updated).toBe(true);
		expect(parseTranscriptVTT(saved.content)).toMatchObject([
			{ id: 1, text: "Corrected caption" },
			{ id: 2, text: "Next" },
		]);
	});
});

it.each([1, 2])("edits only cue %i without a blank separator", (id) => {
	const vtt =
		"WEBVTT\n\n1\n00:00:01.250\t-->\t00:00:02.750 align:start\nThe year\n2026\n2\n00:00:03,125 --> 00:00:04,625\nNext\n";
	const saved = updateVttEntryText(vtt, id, "Fixed");
	expect(saved.updated).toBe(true);
	expect(parseTranscriptVTT(saved.content)).toMatchObject([
		{
			id: 1,
			startTime: 1.25,
			endTime: 2.75,
			text: id === 1 ? "Fixed" : "The year 2026",
		},
		{
			id: 2,
			startTime: 3.125,
			endTime: 4.625,
			text: id === 2 ? "Fixed" : "Next",
		},
	]);
});
it("does not edit a numeric payload before an arrow in spoken text", () => {
	const vtt = "WEBVTT\n\n1\n00:00:00.000 --> 00:00:01.000\n2\nA --> B\n";
	expect(updateVttEntryText(vtt, 2, "Fixed")).toEqual({
		updated: false,
		content: vtt,
	});
});

it("keeps an adjacent short timestamp cue editable", () => {
	const input =
		"WEBVTT\n\n1\n00:01.100 --> 00:02.500\nFirst\n2\n00:03.000 --> 00:04.500\nSecond\n";
	const saved = updateVttEntryText(input, 1, "Fixed");
	expect(parseTranscriptVTT(saved.content)).toMatchObject([
		{ id: 1, text: "Fixed", timestamp: "00:01", startTime: 1.1, endTime: 2.5 },
		{ id: 2, text: "Second", timestamp: "00:03", startTime: 3, endTime: 4.5 },
	]);
});

it.each([
	"00:03.000 --> 00:04.000",
	"00:00:03.000 --> 00:00:04.000 align:start",
	"A &amp; B --> <C>",
])("round trips literal cue text %s", (text) => {
	const input =
		"WEBVTT\n\n1\n00:01.000 --> 00:02.000\nOriginal\n2\n00:05.000 --> 00:06.000\nNext\n";
	const saved = updateVttEntryText(input, 1, text);
	expect(saved.updated).toBe(true);
	expect(parseTranscriptVTT(saved.content)).toMatchObject([
		{ id: 1, startTime: 1, text },
		{ id: 2, startTime: 5, text: "Next" },
	]);
	expect(updateVttEntryText(saved.content, 1, "Corrected").content).toBe(
		input.replace("Original", "Corrected"),
	);
});

it("edits unnumbered cues without reusing earlier or later IDs after sorting", () => {
	const input =
		"WEBVTT\n\n1\n00:01.000 --> 00:02.000\nFirst\n\n00:05.000 --> 00:06.000\nLast\n\n2\n00:03.000 --> 00:04.000\nMiddle\n";
	const rows = parseTranscriptVTT(input);
	expect(rows.map((row) => row.text)).toEqual(["First", "Middle", "Last"]);
	for (const row of rows) {
		const saved = updateVttEntryText(input, row.id, "Fixed");
		expect(saved.updated).toBe(true);
		expect(saved.content).toBe(input.replace(row.text, "Fixed"));
	}
});

it("keeps adjacent identifierless cues editable after a numeric replacement", () => {
	const input =
		"WEBVTT\n\n00:01.000 --> 00:02.000\nFirst\n00:03.000 --> 00:04.000\nSecond";
	const rows = parseTranscriptVTT(input);
	const first = rows[0]?.id;
	const second = rows[1]?.id;
	if (!first || !second) throw new Error("Missing editable cue ID");
	expect(first).not.toBe(second);
	const saved = updateVttEntryText(input, first, "007");
	const edited = updateVttEntryText(saved.content, second, "Last");
	expect(parseTranscriptVTT(edited.content)).toMatchObject([
		{ id: first, text: "007" },
		{ id: second, text: "Last" },
	]);
});

it("preserves ID zero and disambiguates repeated IDs", () => {
	const input =
		"WEBVTT\n\n0\n00:01.000 --> 00:02.000\nFirst\n\n0\n00:03.000 --> 00:04.000\nSecond";
	const rows = parseTranscriptVTT(input);
	expect(rows[0]?.id).toBe(0);
	for (const row of rows) {
		expect(updateVttEntryText(input, row.id, "Fixed").content).toBe(
			input.replace(row.text, "Fixed"),
		);
	}
});
