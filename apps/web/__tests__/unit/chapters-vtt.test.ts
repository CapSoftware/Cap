import { describe, expect, it } from "vitest";
import { parseVttCues } from "@/app/s/[videoId]/_components/timeline/waveform-envelope";
import { formatChaptersAsVTT } from "@/app/s/[videoId]/_components/utils/transcript-utils";

function chapterIndexAt(
	chapters: { title: string; start: number }[],
	time: number,
) {
	return parseVttCues(formatChaptersAsVTT(chapters)).findIndex(
		(cue) => time >= cue.start && time < cue.end,
	);
}

describe("formatChaptersAsVTT", () => {
	const chapters = [
		{ title: "Intro", start: 0 },
		{ title: "Demo", start: 300 },
	];

	it("keeps the last chapter active until the video ends", () => {
		expect(chapterIndexAt(chapters, 330)).toBe(1);
		expect(chapterIndexAt(chapters, 400)).toBe(1);
		expect(chapterIndexAt(chapters, 3 * 60 * 60)).toBe(1);
		expect(chapterIndexAt(chapters, 25 * 60 * 60)).toBe(1);
	});

	it("covers the whole video when there is one chapter", () => {
		expect(chapterIndexAt([{ title: "Demo", start: 0 }], 1800)).toBe(0);
	});

	it("ends every other chapter where the next one starts", () => {
		expect(chapterIndexAt(chapters, 299)).toBe(0);
		expect(chapterIndexAt(chapters, 300)).toBe(1);
	});
});
