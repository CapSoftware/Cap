import { expect, test } from "bun:test";
import { lastBlockTimestamp, timecodeScaleNs } from "../../lib/matroska-tail";

const cluster = [0x1f, 0x43, 0xb6, 0x75];
const sample = [...cluster, 0x88, 0xe7, 0x81, 7, 0xa3, 0x83, 0x81, 0, 5];

test("searches only the supplied tail and skips invalid trailing clusters", () => {
	const data = new Uint8Array([...sample, ...sample, ...cluster, 0, ...sample]);
	expect(lastBlockTimestamp(data.subarray(sample.length, -sample.length))).toBe(
		12,
	);
	expect(
		lastBlockTimestamp(data.subarray(sample.length * 2, -sample.length)),
	).toBeNull();
	expect(lastBlockTimestamp(new Uint8Array(sample))).toBe(12);
});

test("stops after the last 64 cluster candidates", () => {
	const bytes = new Uint8Array([
		...sample,
		...Array.from({ length: 64 }, () => [...cluster, 0]).flat(),
	]);
	expect(lastBlockTimestamp(bytes)).toBeNull();
	expect(lastBlockTimestamp(bytes.subarray(0, -5))).toBe(12);
});

test("finds the first readable scale in a sliced header", () => {
	const id = [0x2a, 0xd7, 0xb1];
	const data = new Uint8Array([
		...id,
		0x81,
		1,
		...id,
		0,
		...id,
		0x81,
		2,
		...id,
		0x81,
		3,
	]);
	expect(timecodeScaleNs(data.subarray(5))).toBe(2);
});
