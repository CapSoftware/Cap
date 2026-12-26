import { describe, expect, it } from "vitest";
import { getActiveCaptionText } from "@/app/s/[videoId]/_components/caption-cues";

function createCueList(
	cues: { startTime: number; text: string }[],
): TextTrackCueList {
	return {
		length: cues.length,
		item: (index: number) => cues[index] ?? null,
		getCueById: () => null,
	} as unknown as TextTrackCueList;
}

describe("getActiveCaptionText", () => {
	it("returns an empty caption when no cue is active", () => {
		expect(getActiveCaptionText(null)).toBe("");
		expect(getActiveCaptionText(createCueList([]))).toBe("");
	});

	it("uses the latest active cue when cues overlap", () => {
		const activeCues = createCueList([
			{ startTime: 0, text: "First caption" },
			{ startTime: 3.199, text: "<v Speaker>Second caption</v>" },
		]);

		expect(getActiveCaptionText(activeCues)).toBe("Second caption");
	});

	it.each([
		"if a < b and c > d then stop",
		"use Array<string> here",
		"open <Settings> first",
	])("keeps spoken text in angle brackets: %s", (text) => {
		expect(getActiveCaptionText(createCueList([{ startTime: 0, text }]))).toBe(
			text,
		);
	});

	it("removes WebVTT tags and inline timestamps", () => {
		const text =
			"<v.loud Bob>Hi</v> <c.big.red>there</c> <i>you</i> <00:00:05.000>and <lang en-GB>me</lang>";
		expect(getActiveCaptionText(createCueList([{ startTime: 0, text }]))).toBe(
			"Hi there you and me",
		);
	});

	it("removes a class tag whose name has a non-breaking space", () => {
		const text = "<c.two\u00a0words>Hi</c>";
		expect(getActiveCaptionText(createCueList([{ startTime: 0, text }]))).toBe(
			"Hi",
		);
	});
});
