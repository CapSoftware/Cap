import { describe, expect, test } from "bun:test";
import { countSegments, isTrackAbsent } from "../../loom-importer/rebuild";

const stored = (...ranges: Array<[number, number]>) => {
	const probed: number[] = [];
	const exists = async (index: number) => {
		probed.push(index);
		return ranges.some(([start, end]) => index >= start && index <= end);
	};
	return { exists, probed };
};

describe("countSegments", () => {
	test("counts a contiguous run", async () => {
		expect(await countSegments(stored([0, 1878]).exists)).toBe(1879);
		expect(await countSegments(stored([0, 0]).exists)).toBe(1);
	});

	test("reports a track with no first segment as absent", async () => {
		expect(await countSegments(stored().exists)).toBe(0);
	});

	test("rejects a gap that looks like the end of the recording", async () => {
		expect(await countSegments(stored([0, 7], [16, 99]).exists)).toBeNull();
		expect(await countSegments(stored([0, 7], [16, 20]).exists)).toBeNull();
		expect(await countSegments(stored([0, 1], [3, 3]).exists)).toBeNull();
	});

	test("rejects a long run that resumes after a gap", async () => {
		expect(await countSegments(stored([0, 99], [300, 1878]).exists)).toBeNull();
	});
});

describe("isTrackAbsent", () => {
	test("accepts a track with no segments", async () => {
		expect(await isTrackAbsent(stored().exists, 1879)).toBe(true);
	});

	test("rejects a track whose first segment alone is missing", async () => {
		expect(await isTrackAbsent(stored([1, 1878]).exists, 1879)).toBe(false);
	});
});
