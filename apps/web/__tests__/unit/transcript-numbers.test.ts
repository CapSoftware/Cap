import { describe, expect, it } from "vitest";
import { parseTranscriptVTT } from "@/app/s/[videoId]/_components/utils/parse-transcript-vtt";
import { formatToWebVTT } from "@/lib/transcribe-utils";
import { updateVttEntryText } from "@/lib/transcript-vtt";

describe("transcript numeric captions", () => {
	const parse = parseTranscriptVTT;

	it("preserves numbers separated into their own caption by a pause", () => {
		const vtt = formatToWebVTT({
			words: [
				{ text: "The", start: 0, end: 100 },
				{ text: "year", start: 150, end: 300 },
				{ text: "is", start: 350, end: 500 },
				{ text: "2026", start: 1500, end: 1900 },
				{ text: "Next.", start: 3000, end: 3500 },
			],
		});

		expect(parse(vtt).map(({ id, text }) => ({ id, text }))).toEqual([
			{ id: 1, text: "The year is" },
			{ id: 2, text: "2026" },
			{ id: 3, text: "Next." },
		]);
	});

	it.each(["0", "007"])("retains a saved correction to %s", (text) => {
		const original = formatToWebVTT({
			words: [{ text: "Zero.", start: 0, end: 1000 }],
		});
		const saved = updateVttEntryText(original, 1, text);

		expect(saved.updated).toBe(true);
		expect(parse(saved.content)).toMatchObject([
			{ id: 1, text, timestamp: "00:00", startTime: 0 },
		]);
	});

	it("never assigns a spoken number to the next cue as its ID", () => {
		const input =
			"WEBVTT\n\n00:01.000 --> 00:02.000\n2026\n00:03.000 --> 00:04.000\nNext\n";
		expect(parse(input)).toMatchObject([
			{ id: 1, text: "2026" },
			{ id: 2, text: "Next" },
		]);
		expect(updateVttEntryText(input, 2, "Edited").content).toBe(
			input.replace("Next", "Edited"),
		);
	});

	it("keeps 007 as speech after cue 6 when editing the next cue", () => {
		const input =
			"WEBVTT\n\n6\n00:01.000 --> 00:02.000\n007\n00:03.000 --> 00:04.000\nNext\n";
		expect(parse(input)).toMatchObject([
			{ id: 6, text: "007" },
			{ id: 1, text: "Next" },
		]);
		expect(updateVttEntryText(input, 1, "Edited").content).toBe(
			input.replace("Next", "Edited"),
		);
	});

	it.each(["007", "07", "7"])("keeps ID %s after empty cue 006", (id) => {
		const input = `WEBVTT\n\n006\n00:01.000 --> 00:02.000\n${id}\n00:03.000 --> 00:04.000\nNext\n`;
		expect(parse(input)).toMatchObject([{ id: 7, text: "Next" }]);
		expect(updateVttEntryText(input, 7, "Edited").content).toBe(
			input.replace("Next", "Edited"),
		);
	});

	it("skips consecutive empty cues without shifting the next edit", () => {
		const input =
			"WEBVTT\n\n0\n00:00.000 --> 00:01.000\n1\n00:01.000 --> 00:02.000\n2\n00:02.000 --> 00:03.000\nNext\n";
		expect(parse(input)).toMatchObject([{ id: 2, text: "Next", startTime: 2 }]);
		expect(updateVttEntryText(input, 2, "Edited").content).toBe(
			input.replace("Next", "Edited"),
		);
	});

	it("keeps spoken numbers separate from the numbering of adjacent cues", () => {
		const input =
			"WEBVTT\n\n1\n00:01.000 --> 00:02.000\n2026\n00:03.000 --> 00:04.000\n2027\n00:05.000 --> 00:06.000\nNext\n";
		expect(parse(input)).toMatchObject([
			{ id: 1, text: "2026" },
			{ id: 2, text: "2027" },
			{ id: 3, text: "Next" },
		]);
	});

	it("keeps the next caption's ID when an earlier cue has no text", () => {
		const vtt =
			"WEBVTT\n\n1\n00:00:00.000 --> 00:00:01.000\n\n2\n00:00:01.000 --> 00:00:02.000\nHello\n";

		expect(parse(vtt)).toMatchObject([
			{ id: 2, timestamp: "00:01", startTime: 1, text: "Hello" },
		]);
	});
});

it("preserves fractional seek and end times when reloading a saved numeric caption", () => {
	const original = "WEBVTT\n\n1\n00:00:01.500 --> 00:00:02.750\nBond\n";
	const saved = updateVttEntryText(original, 1, "007");

	expect(saved.updated).toBe(true);
	expect(parseTranscriptVTT(saved.content)).toEqual([
		{ id: 1, text: "007", timestamp: "00:01", startTime: 1.5, endTime: 2.75 },
	]);
});
