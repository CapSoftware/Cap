import { describe, expect, it } from "vitest";
import {
	assignSpeakersToEntries,
	getSpeakerLabel,
	getSpeakerOrder,
	getSpeakerTurns,
	hasMultipleSpeakers,
	isSpeakerId,
	MAX_SPEAKER_NAME_LENGTH,
	parseSpeakerNames,
	setSpeakerName,
} from "@/lib/transcript-speakers";

const word = (speaker: string | null, startMs: number, endMs: number) => ({
	speaker,
	startMs,
	endMs,
});

describe("getSpeakerOrder", () => {
	it("lists speakers by first appearance and skips unknown words", () => {
		expect(
			getSpeakerOrder([
				word(null, 0, 100),
				word("B", 100, 200),
				word("A", 200, 300),
				word("B", 300, 400),
			]),
		).toEqual(["B", "A"]);
	});

	it("is empty for transcripts recorded before speaker labels", () => {
		expect(getSpeakerOrder([word(null, 0, 100), word(null, 100, 200)])).toEqual(
			[],
		);
	});
});

describe("getSpeakerTurns", () => {
	it("merges consecutive words from the same speaker", () => {
		expect(
			getSpeakerTurns([
				word("A", 0, 100),
				word("A", 150, 300),
				word("B", 400, 500),
				word("A", 600, 700),
			]),
		).toEqual([
			{ speaker: "A", startMs: 0, endMs: 300 },
			{ speaker: "B", startMs: 400, endMs: 500 },
			{ speaker: "A", startMs: 600, endMs: 700 },
		]);
	});

	it("splits a turn around words with no speaker", () => {
		expect(
			getSpeakerTurns([
				word("A", 0, 100),
				word(null, 100, 200),
				word("A", 200, 300),
			]),
		).toEqual([
			{ speaker: "A", startMs: 0, endMs: 100 },
			{ speaker: "A", startMs: 200, endMs: 300 },
		]);
	});
});

describe("assignSpeakersToEntries", () => {
	const turns = [
		{ speaker: "A", startMs: 0, endMs: 2_000 },
		{ speaker: "B", startMs: 2_100, endMs: 5_000 },
		{ speaker: "A", startMs: 7_000, endMs: 8_000 },
	];

	it("gives each cue the speaker that overlaps it most", () => {
		expect(
			assignSpeakersToEntries(
				[
					{ startTime: 0, endTime: 1.5 },
					{ startTime: 1.8, endTime: 4 },
					{ startTime: 7.2, endTime: 7.9 },
				],
				turns,
			),
		).toEqual(["A", "B", "A"]);
	});

	it("leaves a cue with no overlapping turn unassigned", () => {
		expect(
			assignSpeakersToEntries([{ startTime: 5.5, endTime: 6.5 }], turns),
		).toEqual([null]);
	});

	it("leaves every cue unassigned when there are no turns", () => {
		expect(
			assignSpeakersToEntries(
				[
					{ startTime: 0, endTime: 1 },
					{ startTime: 1, endTime: 2 },
				],
				[],
			),
		).toEqual([null, null]);
	});
});

describe("speaker labels", () => {
	it("numbers speakers by first appearance until they are named", () => {
		expect(getSpeakerLabel("B", ["B", "A"], {})).toBe("Speaker 1");
		expect(getSpeakerLabel("A", ["B", "A"], {})).toBe("Speaker 2");
		expect(getSpeakerLabel("A", ["B", "A"], { A: "Richie" })).toBe("Richie");
	});

	it("falls back to an unknown speaker", () => {
		expect(getSpeakerLabel(null, ["A", "B"], {})).toBe("Unknown speaker");
		expect(getSpeakerLabel("Z", ["A", "B"], {})).toBe("Unknown speaker");
	});

	it("shows labels only when more than one speaker was detected", () => {
		expect(hasMultipleSpeakers(null)).toBe(false);
		expect(hasMultipleSpeakers({ speakers: ["A"], turns: [], names: {} })).toBe(
			false,
		);
		expect(
			hasMultipleSpeakers({ speakers: ["A", "B"], turns: [], names: {} }),
		).toBe(true);
	});
});

describe("speaker names", () => {
	it("accepts only short provider speaker ids", () => {
		expect(isSpeakerId("A")).toBe(true);
		expect(isSpeakerId("0")).toBe(true);
		expect(isSpeakerId("")).toBe(false);
		expect(isSpeakerId("A.B")).toBe(false);
		expect(isSpeakerId("$.x")).toBe(false);
		expect(isSpeakerId(1)).toBe(false);
	});

	it("drops malformed stored names", () => {
		expect(
			parseSpeakerNames({
				A: "  Ada   Lovelace ",
				B: "",
				C: 3,
				"bad.id": "Eve",
			}),
		).toEqual({ A: "Ada Lovelace" });
		expect(parseSpeakerNames(null)).toEqual({});
		expect(parseSpeakerNames(["A"])).toEqual({});
	});

	it("sets, trims and clears a name without touching other speakers", () => {
		const named = setSpeakerName({ A: "Ada" }, "B", "  Grace ");
		expect(named).toEqual({ A: "Ada", B: "Grace" });
		expect(setSpeakerName(named, "A", "   ")).toEqual({ B: "Grace" });
		expect(
			setSpeakerName({}, "A", "x".repeat(MAX_SPEAKER_NAME_LENGTH + 10)).A,
		).toHaveLength(MAX_SPEAKER_NAME_LENGTH);
	});
});
