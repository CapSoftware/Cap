import { describe, expect, test } from "bun:test";
import {
	readAvcParameterSets,
	sampleUsesOnlyKnownParameterSets,
} from "../../lib/media-probe-read";

const sps = [0x67, 0x64, 0x00, 0x1f, 0xac];
const otherSps = [0x67, 0x42, 0x00, 0x1f, 0xac];
const pps = [0x68, 0xeb, 0xe3];
const slice = [0x65, 0x88, 0x84];

function avcConfig(
	spsList: number[][],
	ppsList: number[][],
	version = 1,
): Uint8Array {
	const entries = (list: number[][]) =>
		list.flatMap((nal) => [nal.length >> 8, nal.length & 0xff, ...nal]);
	return Uint8Array.from([
		version,
		0x64,
		0x00,
		0x1f,
		0xff,
		0xe0 | spsList.length,
		...entries(spsList),
		ppsList.length,
		...entries(ppsList),
	]);
}

function sample(...nals: number[][]): Uint8Array {
	return Uint8Array.from(
		nals.flatMap((nal) => [0, 0, nal.length >> 8, nal.length & 0xff, ...nal]),
	);
}

describe("avc decoder configuration", () => {
	test("reads the SPS and PPS a header lists", () => {
		const known = readAvcParameterSets(avcConfig([sps], [pps]));
		expect(known?.lengthSize).toBe(4);
		expect(known?.sets.map((set) => [...set])).toEqual([sps, pps]);
	});

	test("requires a single SPS for copying but allows multiple picture parameter sets", () => {
		expect(readAvcParameterSets(avcConfig([sps, otherSps], [pps]))).toBeNull();
		expect(
			readAvcParameterSets(avcConfig([sps], [pps, pps]))?.sets,
		).toHaveLength(3);
	});

	test("refuses a header that cannot configure a decoder", () => {
		expect(readAvcParameterSets(avcConfig([], []))).toBeNull();
		expect(readAvcParameterSets(avcConfig([sps], []))).toBeNull();
		expect(readAvcParameterSets(avcConfig([sps], [pps], 0))).toBeNull();
		expect(readAvcParameterSets(avcConfig([slice], [pps]))).toBeNull();
		expect(readAvcParameterSets(avcConfig([sps], [sps]))).toBeNull();
		expect(
			readAvcParameterSets(avcConfig([sps], [pps]).subarray(0, 12)),
		).toBeNull();
		const threeByteLengths = avcConfig([sps], [pps]);
		threeByteLengths[4] = 0xfe;
		expect(readAvcParameterSets(threeByteLengths)).toBeNull();
	});

	test("accepts samples that repeat only the header's parameter sets", () => {
		const known = readAvcParameterSets(avcConfig([sps], [pps]));
		if (!known) throw new Error("header did not parse");
		expect(sampleUsesOnlyKnownParameterSets(sample(slice), known)).toBe(true);
		expect(
			sampleUsesOnlyKnownParameterSets(sample(sps, pps, slice), known),
		).toBe(true);
		expect(
			sampleUsesOnlyKnownParameterSets(sample(otherSps, pps, slice), known),
		).toBe(false);
		expect(
			sampleUsesOnlyKnownParameterSets(sample(slice).subarray(0, 5), known),
		).toBe(false);
		expect(sampleUsesOnlyKnownParameterSets(sample(), known)).toBe(false);
		expect(sampleUsesOnlyKnownParameterSets(sample([], slice), known)).toBe(
			false,
		);
	});
});
