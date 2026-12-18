import { describe, expect, test } from "bun:test";
import { lastBlockTimestamp, timecodeScaleNs } from "../../lib/matroska-tail";

const marker = [0x1f, 0x43, 0xb6, 0x75];

function cluster(time: number) {
	return [...marker, 0x88, 0xe7, 0x81, time, 0xa3, 0x83, 0x81, 0, 5];
}

describe("Matroska tail search", () => {
	test("uses the last readable cluster within the byte view", () => {
		const data = Uint8Array.from([
			...cluster(10),
			...cluster(20),
			...cluster(30),
			...marker,
			...cluster(40),
		]);
		const length = cluster(0).length;
		expect(lastBlockTimestamp(data.subarray(length, -length))).toBe(35);
		expect(lastBlockTimestamp(data.subarray(3 * length, -length))).toBeNull();
		expect(lastBlockTimestamp(data.subarray(0, 0))).toBeNull();
	});

	test("limits malformed candidates to the final 64 markers", () => {
		const invalid = Array.from({ length: 64 }, () => [...marker, 0]).flat();
		const data = Uint8Array.from([...cluster(1), ...invalid]);
		expect(lastBlockTimestamp(data)).toBeNull();
		expect(lastBlockTimestamp(data.subarray(0, -5))).toBe(6);
	});

	test("skips invalid scales and respects head boundaries", () => {
		const scale = [0x2a, 0xd7, 0xb1, 0x81];
		const data = Uint8Array.from([
			...scale,
			3,
			...scale,
			0,
			...scale,
			7,
			...scale,
			9,
		]);
		expect(timecodeScaleNs(data.subarray(5))).toBe(7);
		expect(timecodeScaleNs(data.subarray(5, 10))).toBe(1_000_000);
	});
});
