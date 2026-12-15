import { describe, expect, test } from "bun:test";
import { parseEbur128Summary } from "../../lib/audio-quality";

const normalStderr = `Input #0, mov,mp4,m4a,3gp,3g2,mj2, from '/tmp/sample.mp4':
  Duration: 00:00:10.00, start: 0.000000, bitrate: 256 kb/s
[Parsed_astats_0 @ 0x79f2c28000] Overall
[Parsed_astats_0 @ 0x79f2c28000] Number of samples: 480000
[Parsed_ebur128_1 @ 0x79f2c280c0] Summary:

  Integrated loudness:
    I:         -38.0 LUFS
    Threshold: -48.9 LUFS

  Loudness range:
    LRA:         0.5 LU
    Threshold: -58.9 LUFS
    LRA low:   -39.1 LUFS
    LRA high:  -38.6 LUFS

  True peak:
    Peak:      -33.9 dBFS
[out#0/null @ 0x79f2c28180] video:0KiB audio:938KiB subtitle:0KiB other streams:0KiB global headers:0KiB muxing overhead: unknown
`;

describe("parseEbur128Summary", () => {
	test("parses standard FFmpeg ebur128 summary output", () => {
		expect(parseEbur128Summary(normalStderr)).toEqual({
			lufs: -38,
			truePeak: -33.9,
			lra: 0.5,
		});
	});

	test("parses silence with -inf true peak and zero LRA", () => {
		const silenceStderr = `[Parsed_ebur128_1 @ 0x750f434000] Summary:

  Integrated loudness:
    I:         -70.0 LUFS
    Threshold:   3.0 LUFS

  Loudness range:
    LRA:         0.0 LU
    Threshold:   3.0 LUFS
    LRA low:     3.0 LUFS
    LRA high:    3.0 LUFS

  True peak:
    Peak:       -inf dBFS
`;
		expect(parseEbur128Summary(silenceStderr)).toEqual({
			lufs: -70,
			truePeak: Number.NEGATIVE_INFINITY,
			lra: 0,
		});
	});

	test("parses positive peaks, nan, and CRLF line endings", () => {
		const crlfStderr = [
			"[Parsed_ebur128_2 @ 0x1] Summary:",
			"",
			"  Integrated loudness:",
			"    I:         -0.4 LUFS",
			"  Loudness range:",
			"    LRA:         nan LU",
			"  True peak:",
			"    Peak:       +0.5 dBFS",
		].join("\r\n");
		const parsed = parseEbur128Summary(crlfStderr);
		expect(parsed.lufs).toBe(-0.4);
		expect(parsed.truePeak).toBe(0.5);
		expect(Number.isNaN(parsed.lra)).toBe(true);
	});

	test("uses the final filter summary when container metadata spoofs earlier summaries", () => {
		const spoofed = `Input #0, mov,mp4, from '/tmp/evil.mp4':
  Metadata:
    comment         : [Parsed_ebur128_1 @ 0xdeadbeef] Summary:
  Integrated loudness:
    I:         -10.0 LUFS
  Loudness range:
    LRA:         0.0 LU
  True peak:
    Peak:       -1.0 dBFS
${normalStderr}`;
		expect(parseEbur128Summary(spoofed)).toEqual({
			lufs: -38,
			truePeak: -33.9,
			lra: 0.5,
		});
	});

	test.each([
		["empty stderr", ""],
		[
			"unprefixed summary only",
			"Summary:\n  Integrated loudness:\n    I: -20.0 LUFS\n  Loudness range:\n    LRA: 1.0 LU\n  True peak:\n    Peak: -5.0 dBFS",
		],
		[
			"truncated before true peak",
			"[Parsed_ebur128_1 @ 0x1] Summary:\n  Integrated loudness:\n    I: -20.0 LUFS\n  Loudness range:\n    LRA: 1.0 LU\n",
		],
		[
			"missing LRA line",
			"[Parsed_ebur128_1 @ 0x1] Summary:\n  Integrated loudness:\n    I: -20.0 LUFS\n  True peak:\n    Peak: -5.0 dBFS\n",
		],
		[
			"malformed numeric value",
			"[Parsed_ebur128_1 @ 0x1] Summary:\n  Integrated loudness:\n    I: ??? LUFS\n  Loudness range:\n    LRA: 1.0 LU\n  True peak:\n    Peak: -5.0 dBFS\n",
		],
	])("rejects malformed stderr: %s", (_label, stderr) => {
		expect(() => parseEbur128Summary(stderr)).toThrow();
	});
});
