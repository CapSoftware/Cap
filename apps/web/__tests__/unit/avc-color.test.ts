import { expect, it } from "vitest";
import { setAvcColor } from "@/lib/avc-color";

const sdr: VideoColorSpaceInit = {
	primaries: "bt709",
	transfer: "bt709",
	matrix: "bt709",
};

const headers = [
	[
		360,
		101,
		"0164001effe100152764001eac5230280bfe5c05b8101011856bdef80801000428fe09cb",
	],
	[
		720,
		97,
		"0164001fffe100152764001fac523014016ec05b8101011856bdef808001000428fe09cb",
	],
	[
		1080,
		107,
		"01640028ffe1001627640028ac52301e0089f97016e040404615af7be02001000428fe09cb",
	],
	[
		854,
		101,
		"0164001fffe100152764001fac5230360f79bc05b8101011856bdef80801000428fe09cb",
	],
	[
		480,
		101,
		"0164001fffe100152764001fac5230781b7e6c05b8101011856bdef80801000428fe09cb",
	],
] as const;

function config(hex: string): VideoDecoderConfig {
	return {
		codec: "avc1.64001f",
		description: Uint8Array.from(Buffer.from(hex, "hex")).buffer,
		colorSpace: { ...sdr, transfer: "iec61966-2-1", fullRange: true },
	};
}

function bits(c: VideoDecoderConfig) {
	return Array.from(new Uint8Array(c.description as ArrayBuffer), (byte) =>
		byte.toString(2).padStart(8, "0"),
	).join("");
}

it.each(headers)(
	"writes both colour labels on the %i control",
	(_, offset, hex) => {
		const c = config(hex);
		const first = 64 + offset;
		const original = bits(c);
		expect(original.slice(first, first + 24)).toBe("00000010".repeat(3));
		setAvcColor(c, sdr);
		expect(bits(c)).toBe(
			original.slice(0, first) +
				"00000001".repeat(3) +
				original.slice(first + 24),
		);
		expect(c.colorSpace).toEqual({ ...sdr, fullRange: true });
	},
);

it("also writes the 601 family and keeps the full-range flag", () => {
	const c = config(headers[0][2]);
	const value = {
		primaries: "smpte170m",
		transfer: "smpte170m",
		matrix: "smpte170m",
	} as const;
	setAvcColor(c, value);
	expect(bits(c).slice(164, 189)).toBe(`1${"00000110".repeat(3)}`);
	expect(c.colorSpace).toEqual({ ...value, fullRange: true });
});

it.each([
	["bt709", "00000001"],
	["iec61966-2-1", "00001101"],
] as const)("keeps P3 with %s transfer in both headers", (transfer, code) => {
	const c = config(headers[2][2]);
	const color: VideoColorSpaceInit = {
		...sdr,
		primaries: "smpte432" as VideoColorPrimaries,
		transfer,
	};
	setAvcColor(c, color);
	expect(c.colorSpace).toEqual({ ...color, fullRange: true });
	expect(bits(c).slice(171, 195)).toBe(`00001100${code}00000001`);
});

it.each([{}, { matrix: "bt709" as const }, { ...sdr, transfer: null }])(
	"does not invent missing colour fields for %j",
	(color) => {
		const c = config(headers[0][2]);
		const original = bits(c);
		setAvcColor(c, color);
		expect(bits(c)).toBe(original);
		expect(c.colorSpace).toBeUndefined();
	},
);

it("recognises a limited-range SPS and keeps its range", () => {
	const c = config(headers[0][2].replace("5c05b810", "5c05a810"));
	c.colorSpace = { fullRange: false };
	const original = bits(c);
	expect(original.slice(163, 189)).toBe(`01${"00000010".repeat(3)}`);
	setAvcColor(c, { ...sdr, fullRange: true });
	expect(c.colorSpace).toEqual({ ...sdr, fullRange: false });
	expect(bits(c).slice(163, 189)).toBe(`01${"00000001".repeat(3)}`);
});

it("does not rewrite the SPS if its range differs from the encoder's", () => {
	const c = config(headers[0][2]);
	c.colorSpace = { fullRange: false };
	const original = bits(c);
	setAvcColor(c, { ...sdr, fullRange: true });
	expect(c.colorSpace).toEqual({ ...sdr, fullRange: false });
	expect(bits(c)).toBe(original);
});

it.each([undefined, { fullRange: null }, { matrix: "bt709" as const }])(
	"does not guess when the encoder supplies no range in %j",
	(space) => {
		const c = config(headers[0][2]);
		c.colorSpace = space;
		const original = bits(c);
		setAvcColor(c, sdr);
		expect(c.colorSpace).toBeUndefined();
		expect(bits(c)).toBe(original);
	},
);

it("leaves a truncated or unfamiliar description unchanged", () => {
	const example = headers[0][2];
	for (const hex of [
		...Array.from({ length: example.length / 2 }, (_, i) =>
			example.slice(0, 2 * i),
		),
		example.replace("e10015", "e100ff"),
		example.replace("01000428fe09cb", "01000528fe09cb"),
		example.replace("2764001e", "6764001e"),
		example.replace("e10015", "e20015"),
		example.replace("ac5230", "ac5232"),
		example.replace("b8101011", "b8201011"),
		example.replace("280bfe", "000003"),
		example.replace("5230280bfe5c", "52300000035c"),
		example.replace("b810", "a810"),
	]) {
		const c = config(hex);
		const before = structuredClone(c);
		setAvcColor(c, sdr);
		expect(c.description).toEqual(before.description);
	}
});
