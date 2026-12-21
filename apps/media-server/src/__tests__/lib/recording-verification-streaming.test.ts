import { describe, expect, test } from "bun:test";
import { createHash, type Hash } from "node:crypto";
import {
	collectDecoderLines,
	type DecodedStream,
	finalizeDecodedStreamTimeline,
	readFrameEvidence,
} from "../../lib/recording-verification";

interface ReferenceDecodedStream {
	kind?: "video" | "audio";
	timeBase?: number;
	timeBaseNumerator?: bigint;
	timeBaseDenominator?: bigint;
	firstVideoPts?: bigint;
	lastVideoPts?: bigint;
	lastVideoEndPts?: bigint;
	terminalVideoFrameCount?: number;
	sampleRate?: number;
	frameCount: number;
	sampleCount: number;
	decodedBytes: number;
	startTime: number;
	endTime: number;
	previousTime: number;
	maximumGap: number;
	timeline: Hash;
	contentSha256?: string;
	format: string[];
	previousAudioOffset: number;
}

function referenceRelativeVideoNanoseconds(
	stream: ReferenceDecodedStream,
	timestamp: bigint,
): bigint {
	const { firstVideoPts, timeBaseNumerator, timeBaseDenominator } = stream;
	if (
		firstVideoPts === undefined ||
		!timeBaseNumerator ||
		!timeBaseDenominator
	) {
		throw new Error("Decoded recording frame has no stream metadata");
	}
	const scaled =
		(timestamp - firstVideoPts) * timeBaseNumerator * 1_000_000_000n;
	return (scaled + timeBaseDenominator / 2n) / timeBaseDenominator;
}

function referenceDecodeLine(
	line: string,
	streams: Map<number, ReferenceDecodedStream>,
	allowVideoTies = false,
): void {
	if (!line) return;
	const digest = line.match(/^(\d+),(v|a),SHA256=([a-f0-9]{64})$/);
	if (digest) {
		const stream = streams.get(Number(digest[1]));
		if (
			!stream ||
			stream.contentSha256 ||
			stream.kind !== (digest[2] === "v" ? "video" : "audio")
		) {
			throw new Error("Invalid decoded recording content digest");
		}
		stream.contentSha256 = digest[3];
		return;
	}
	const metadata = line.match(
		/^#(tb|media_type|sample_rate|dimensions|sar|channel_layout_name) (\d+):\s*(.+)$/,
	);
	if (metadata) {
		const index = Number(metadata[2]);
		if (index > 1) throw new Error("Unexpected decoded recording stream");
		const stream = streams.get(index) ?? {
			frameCount: 0,
			sampleCount: 0,
			decodedBytes: 0,
			startTime: Number.POSITIVE_INFINITY,
			endTime: Number.NEGATIVE_INFINITY,
			previousTime: Number.NEGATIVE_INFINITY,
			maximumGap: 0,
			timeline: createHash("sha256"),
			format: [],
			previousAudioOffset: 0,
		};
		streams.set(index, stream);
		if (metadata[1] === "tb") {
			const ratio = metadata[3].split("/").map(Number);
			if (
				ratio.length !== 2 ||
				!ratio.every((value) => Number.isSafeInteger(value) && value > 0)
			) {
				throw new Error("Invalid decoded recording timebase");
			}
			stream.timeBase = ratio[0] / ratio[1];
			stream.timeBaseNumerator = BigInt(ratio[0]);
			stream.timeBaseDenominator = BigInt(ratio[1]);
		} else if (metadata[1] === "media_type") {
			if (metadata[3] !== "video" && metadata[3] !== "audio") {
				throw new Error("Invalid decoded recording stream type");
			}
			stream.kind = metadata[3];
		} else if (metadata[1] === "sample_rate") {
			stream.sampleRate = Number(metadata[3]);
			if (!Number.isSafeInteger(stream.sampleRate) || stream.sampleRate <= 0) {
				throw new Error("Invalid decoded recording sample rate");
			}
		} else {
			stream.format.push(`${metadata[1]}:${metadata[3]}`);
		}
		return;
	}
	if (line.startsWith("#")) return;
	const columns = line.split(",").map((value) => value.trim());
	const [index, dts, pts, ticks, bytes] = columns.slice(0, 5).map(Number);
	if (
		columns.length < 6 ||
		![index, dts, pts, ticks, bytes].every(Number.isSafeInteger) ||
		!/^0x[a-f0-9]{8}$/i.test(columns[5]) ||
		ticks <= 0 ||
		bytes <= 0
	) {
		throw new Error("Invalid decoded recording frame");
	}
	const stream = streams.get(index);
	if (!stream?.kind || !stream.timeBase) {
		throw new Error("Decoded recording frame has no stream metadata");
	}
	const startTime = pts * stream.timeBase;
	const duration = ticks * stream.timeBase;
	const endTime = startTime + duration;
	if (
		!Number.isFinite(endTime) ||
		startTime < stream.previousTime ||
		((stream.kind === "audio" || !allowVideoTies) &&
			startTime === stream.previousTime)
	) {
		throw new Error("Decoded recording timestamps are invalid");
	}
	stream.maximumGap = Math.max(
		stream.maximumGap,
		stream.frameCount === 0 ? 0 : startTime - stream.endTime,
	);
	stream.startTime = Math.min(stream.startTime, startTime);
	stream.endTime = Math.max(stream.endTime, endTime);
	stream.previousTime = startTime;
	stream.frameCount++;
	if (!Number.isSafeInteger(stream.decodedBytes + bytes)) {
		throw new Error("Decoded recording byte count exceeded its limit");
	}
	stream.decodedBytes += bytes;
	if (stream.kind === "video") {
		const timestamp = BigInt(pts);
		if (stream.lastVideoPts !== undefined && timestamp < stream.lastVideoPts) {
			throw new Error("Decoded recording timestamps are invalid");
		}
		stream.firstVideoPts ??= timestamp;
		stream.terminalVideoFrameCount =
			stream.lastVideoPts === timestamp
				? (stream.terminalVideoFrameCount ?? 0) + 1
				: 1;
		stream.lastVideoPts = timestamp;
		stream.lastVideoEndPts = timestamp + BigInt(ticks);
		stream.timeline.update(
			`${referenceRelativeVideoNanoseconds(stream, timestamp)},${bytes}\n`,
		);
	}
	if (stream.kind === "audio") {
		if (!stream.sampleRate) {
			throw new Error("Decoded recording audio has no sample rate");
		}
		const samples = duration * stream.sampleRate;
		if (
			Math.abs(samples - Math.round(samples)) > 0.000_001 ||
			!Number.isSafeInteger(stream.sampleCount + Math.round(samples))
		) {
			throw new Error("Invalid decoded recording sample count");
		}
		const offset = Math.round(
			(startTime - stream.startTime) * stream.sampleRate - stream.sampleCount,
		);
		if (offset !== stream.previousAudioOffset) {
			stream.timeline.update(`${stream.sampleCount},${offset}\n`);
			stream.previousAudioOffset = offset;
		}
		stream.sampleCount += Math.round(samples);
	}
}

async function referenceReadFrameEvidence(
	stream: AsyncIterable<Uint8Array>,
	allowVideoTies: boolean,
) {
	const streams = new Map<number, ReferenceDecodedStream>();
	const decoder = new TextDecoder();
	let pending = "";
	for await (const chunk of stream) {
		pending += decoder.decode(chunk, { stream: true });
		let newline = pending.indexOf("\n");
		while (newline !== -1) {
			if (newline > 16_384) {
				throw new Error("Recording decoder output exceeded its limit");
			}
			referenceDecodeLine(
				pending.slice(0, newline).trim(),
				streams,
				allowVideoTies,
			);
			pending = pending.slice(newline + 1);
			newline = pending.indexOf("\n");
		}
		if (pending.length > 16_384) {
			throw new Error("Recording decoder output exceeded its limit");
		}
	}
	pending += decoder.decode();
	referenceDecodeLine(pending.trim(), streams, allowVideoTies);
	return streams;
}

async function referenceCollectDecoderLines(
	stream: AsyncIterable<Uint8Array>,
): Promise<{ lines: string[]; nonComments: number }> {
	const decoder = new TextDecoder();
	const lines: string[] = [];
	let nonComments = 0;
	let pending = "";
	const take = (line: string) => {
		const trimmed = line.trim();
		if (!trimmed) return;
		lines.push(trimmed);
		if (!trimmed.startsWith("#")) nonComments++;
	};
	for await (const chunk of stream) {
		pending += decoder.decode(chunk, { stream: true });
		let newline = pending.indexOf("\n");
		while (newline !== -1) {
			if (newline > 16_384) {
				throw new Error("Recording decoder output exceeded its limit");
			}
			take(pending.slice(0, newline));
			pending = pending.slice(newline + 1);
			newline = pending.indexOf("\n");
		}
		if (pending.length > 16_384) {
			throw new Error("Recording decoder output exceeded its limit");
		}
	}
	take(pending + decoder.decode());
	return { lines, nonComments };
}

async function* chunkBytes(
	payload: Uint8Array,
	chunkSizes: number[],
): AsyncGenerator<Uint8Array> {
	let offset = 0;
	let step = 0;
	while (offset < payload.byteLength) {
		const size = chunkSizes[step % chunkSizes.length];
		step++;
		if (size === 0) {
			yield new Uint8Array(0);
			continue;
		}
		const end = Math.min(payload.byteLength, offset + size);
		yield new Uint8Array(payload.subarray(offset, end));
		offset = end;
	}
}

function summarizeReference(streams: Map<number, ReferenceDecodedStream>) {
	const video = streams.get(0);
	const audio = streams.get(1);
	if (video?.lastVideoEndPts !== undefined) {
		video.timeline.update(
			`end:${referenceRelativeVideoNanoseconds(video, video.lastVideoEndPts)}\n`,
		);
	}
	return {
		video: video
			? {
					frameCount: video.frameCount,
					decodedBytes: video.decodedBytes,
					startTime: video.startTime,
					endTime: video.endTime,
					maximumGap: video.maximumGap,
					terminalVideoFrameCount: video.terminalVideoFrameCount,
					contentSha256: video.contentSha256,
					format: video.format,
					timelineSha256: video.timeline.digest("hex"),
				}
			: null,
		audio: audio
			? {
					frameCount: audio.frameCount,
					sampleCount: audio.sampleCount,
					decodedBytes: audio.decodedBytes,
					startTime: audio.startTime,
					endTime: audio.endTime,
					maximumGap: audio.maximumGap,
					contentSha256: audio.contentSha256,
					format: audio.format,
					timelineSha256: audio.timeline.digest("hex"),
				}
			: null,
	};
}

function summarizeActual(streams: Map<number, DecodedStream>) {
	const video = streams.get(0);
	const audio = streams.get(1);
	return {
		video: video
			? {
					frameCount: video.frameCount,
					decodedBytes: video.decodedBytes,
					startTime: video.startTime,
					endTime: video.endTime,
					maximumGap: video.maximumGap,
					terminalVideoFrameCount: video.terminalVideoFrameCount,
					contentSha256: video.contentSha256,
					format: video.format,
					timelineSha256: finalizeDecodedStreamTimeline(video),
				}
			: null,
		audio: audio
			? {
					frameCount: audio.frameCount,
					sampleCount: audio.sampleCount,
					decodedBytes: audio.decodedBytes,
					startTime: audio.startTime,
					endTime: audio.endTime,
					maximumGap: audio.maximumGap,
					contentSha256: audio.contentSha256,
					format: audio.format,
					timelineSha256: finalizeDecodedStreamTimeline(audio),
				}
			: null,
	};
}

describe("recording-verification streaming parity", () => {
	test("matches reference across 6,000 interleaved video+audio frames with ties, negative PTS, gaps, side data, and digests", async () => {
		const lines: string[] = [
			"#format: framecrc\n",
			"#tb 0: 1/90000\n",
			"#media_type 0: video\n",
			"#dimensions 0: 1920x1080\n",
			"#sar 0: 1/1\n",
			"#tb 1: 1/48000\n",
			"#media_type 1: audio\n",
			"#sample_rate 1: 48000\n",
			"#channel_layout_name 1: stereo\n",
			"\n",
		];
		let audioPts = -1024;
		for (let i = 0; i < 3000; i++) {
			const vPts = i >= 2997 ? 2997 * 1500 - 3000 : i * 1500 - 3000;
			const crcHex = ((i * 2654435761) >>> 0).toString(16).padStart(8, "0");
			const crc = i % 2 === 0 ? `0x${crcHex}` : `0X${crcHex.toUpperCase()}`;
			const extra = i % 100 === 0 ? ", S=1, 16" : "";
			lines.push(
				`0, ${String(vPts).padStart(10)}, ${String(vPts).padStart(10)},     1500,  3110400, ${crc}${extra}\n`,
			);
			if (i === 1000) audioPts += 4096;
			if (i === 2000) audioPts += 2048;
			const aCrc = ((i * 2246822519) >>> 0).toString(16).padStart(8, "0");
			lines.push(
				`1, ${String(audioPts).padStart(10)}, ${String(audioPts).padStart(10)},     1024,    16384, 0x${aCrc}\n`,
			);
			audioPts += 1024;
		}
		lines.push(`0,v,SHA256=${"a".repeat(64)}\n`);
		lines.push(`1,a,SHA256=${"b".repeat(64)}\n`);

		const payload = Buffer.from(lines.join(""), "utf8");
		const expected = summarizeReference(
			await referenceReadFrameEvidence(chunkBytes(payload, [65536]), true),
		);

		const actualStreams = new Map<number, DecodedStream>();
		let progressCalls = 0;
		await readFrameEvidence(
			chunkBytes(payload, [65536]),
			actualStreams,
			true,
			() => {
				progressCalls++;
			},
			true,
		);
		expect(progressCalls).toBeGreaterThan(0);
		expect(summarizeActual(actualStreams)).toEqual(expected);

		const noHashStreams = new Map<number, DecodedStream>();
		await readFrameEvidence(
			chunkBytes(payload, [16384]),
			noHashStreams,
			true,
			undefined,
			false,
		);
		expect(noHashStreams.get(0)?.frameCount).toBe(expected.video?.frameCount);
		expect(noHashStreams.get(0)?.decodedBytes).toBe(
			expected.video?.decodedBytes,
		);
		expect(noHashStreams.get(0)?.terminalVideoFrameCount).toBe(3);
		expect(noHashStreams.get(1)?.sampleCount).toBe(expected.audio?.sampleCount);
		expect(noHashStreams.get(1)?.maximumGap).toBe(expected.audio?.maximumGap);
		expect(noHashStreams.get(0)?.timeline).toBeUndefined();
	});

	test("matches BigInt relativeVideoNanoseconds across tricky denominators, rounding boundaries, and >53-bit deltas", async () => {
		const timeBases = [
			"1/3",
			"1/7",
			"1001/30000",
			"1/90000",
			"1/1000000",
			"1/7999999",
			"1/8000000",
			"1/8000001",
			"1/90000000",
		];
		for (const tb of timeBases) {
			const [, denStr] = tb.split("/");
			const den = Number(denStr);
			const ptsList = [
				0,
				1,
				2,
				Math.max(3, Math.floor(den / 2)),
				Math.max(4, den - 1),
				Math.max(5, den),
				Math.max(6, den + 1),
				Math.max(7, den * 3600 + den - 1),
				Math.max(8, den * 36000 + Math.floor(den / 2)),
			];
			const lines = [
				`#tb 0: ${tb}\n`,
				"#media_type 0: video\n",
				...ptsList.map(
					(pts, i) =>
						`0, ${pts}, ${pts}, 1, ${1000 + i}, 0x${i.toString(16).padStart(8, "0")}\n`,
				),
			];
			const payload = Buffer.from(lines.join(""), "ascii");
			const expected = summarizeReference(
				await referenceReadFrameEvidence(chunkBytes(payload, [4096]), false),
			);
			const actualStreams = new Map<number, DecodedStream>();
			await readFrameEvidence(
				chunkBytes(payload, [4096]),
				actualStreams,
				false,
				undefined,
				true,
			);
			expect(summarizeActual(actualStreams)).toEqual(expected);
		}

		const hugeSpanPayload = Buffer.from(
			[
				"#tb 0: 1/90000",
				"#media_type 0: video",
				"0, -5000000000000000, -5000000000000000, 1500, 1000, 0x00000001",
				"0, 5000000000000000, 5000000000000000, 1500, 2000, 0x00000002",
			].join("\n"),
			"ascii",
		);
		const expectedHuge = summarizeReference(
			await referenceReadFrameEvidence(
				chunkBytes(hugeSpanPayload, [1024]),
				false,
			),
		);
		const actualHuge = new Map<number, DecodedStream>();
		await readFrameEvidence(
			chunkBytes(hugeSpanPayload, [1024]),
			actualHuge,
			false,
			undefined,
			true,
		);
		expect(summarizeActual(actualHuge)).toEqual(expectedHuge);
	});

	test("handles 1-byte chunks, 7-byte chunks, CRLF splits, UTF-8 splits, BOM, no trailing newline, and giant single chunks", async () => {
		const bom = Buffer.from([0xef, 0xbb, 0xbf]);
		const body = Buffer.from(
			[
				"#tb 0: 1/90000\r\n",
				"#media_type 0: video\r\n",
				"#dimensions 0: 1280x720\n",
				"#comment café—🚀\r\n",
				"  0,          0,          0,     1500,   100000, 0x01234567  \r\n",
				"0,       1500,       1500,     1500,   100000, 0x89abcdef\n",
				"0,       3000,       3000,     1500,   100000, 0xABCDEF01",
			].join(""),
			"utf8",
		);
		const payload = Buffer.concat([bom, body]);

		const expectedEvidence = summarizeReference(
			await referenceReadFrameEvidence(
				chunkBytes(payload, [payload.byteLength]),
				false,
			),
		);
		const expectedCollected = await referenceCollectDecoderLines(
			chunkBytes(payload, [payload.byteLength]),
		);

		const crIndex = payload.indexOf(13);
		async function* crlfSplit() {
			yield payload.subarray(0, crIndex + 1);
			yield payload.subarray(crIndex + 1);
		}

		const chunkPatterns: Array<() => AsyncIterable<Uint8Array>> = [
			() => chunkBytes(payload, [1]),
			() => chunkBytes(payload, [7]),
			() => chunkBytes(payload, [0, 2, 0, 11, 1, 0, 19]),
			() => crlfSplit(),
			() => chunkBytes(payload, [payload.byteLength]),
		];

		for (const makeStream of chunkPatterns) {
			const streams = new Map<number, DecodedStream>();
			await readFrameEvidence(makeStream(), streams, false, undefined, true);
			expect(summarizeActual(streams)).toEqual(expectedEvidence);

			const lines: string[] = [];
			let nonComments = 0;
			await collectDecoderLines(makeStream(), lines, () => {
				nonComments++;
			});
			expect(lines).toEqual(expectedCollected.lines);
			expect(nonComments).toBe(expectedCollected.nonComments);
		}

		const giantLines = ["#tb 0: 1/90000\n", "#media_type 0: video\n"];
		for (let i = 0; i < 15_000; i++) {
			const pts = i * 1500;
			giantLines.push(
				`0, ${String(pts).padStart(10)}, ${String(pts).padStart(10)},     1500,  3110400, 0x${i.toString(16).padStart(8, "0")}\n`,
			);
		}
		const giantBuf = Buffer.from(giantLines.join(""), "ascii");
		const giantExpected = summarizeReference(
			await referenceReadFrameEvidence(
				chunkBytes(giantBuf, [giantBuf.byteLength]),
				false,
			),
		);
		const giantStreams = new Map<number, DecodedStream>();
		await readFrameEvidence(
			chunkBytes(giantBuf, [giantBuf.byteLength]),
			giantStreams,
			false,
			undefined,
			true,
		);
		expect(summarizeActual(giantStreams)).toEqual(giantExpected);

		const giantCollected: string[] = [];
		let giantFrames = 0;
		await collectDecoderLines(
			chunkBytes(giantBuf, [giantBuf.byteLength]),
			giantCollected,
			() => {
				giantFrames++;
			},
		);
		expect(giantCollected.length).toBe(15_002);
		expect(giantFrames).toBe(15_000);
	});

	test("accepts a line at the limit whose last character is split across chunks", async () => {
		const first = Buffer.from("#first\n", "utf8");
		const line = Buffer.from(`#${"é".repeat(16_383)}\n`, "utf8");
		const split = line.byteLength - 2;
		for (let run = 0; run < 2; run++) {
			await expect(
				readFrameEvidence(
					chunkBytes(Buffer.concat([first, line]), [
						first.byteLength,
						split,
						2,
					]),
					new Map<number, DecodedStream>(),
					false,
				),
			).resolves.toBeUndefined();
		}
	});

	test("matches reference errors on line limits, malformed frames, SWAR CRC hex boundaries, and invalid timestamps", async () => {
		const exactLimitLine = Buffer.from(`#${"x".repeat(16_383)}\n`, "ascii");
		const okStreams = new Map<number, DecodedStream>();
		await readFrameEvidence(
			chunkBytes(exactLimitLine, [4096]),
			okStreams,
			false,
		);
		const okLines: string[] = [];
		await collectDecoderLines(
			chunkBytes(exactLimitLine, [4096]),
			okLines,
			() => {},
		);
		expect(okLines).toEqual([`#${"x".repeat(16_383)}`]);

		const overLimitLine = Buffer.from(`#${"x".repeat(16_384)}\n`, "ascii");
		await expect(
			readFrameEvidence(
				chunkBytes(overLimitLine, [4096]),
				new Map<number, DecodedStream>(),
				false,
			),
		).rejects.toThrow("Recording decoder output exceeded its limit");
		await expect(
			collectDecoderLines(chunkBytes(overLimitLine, [4096]), [], () => {}),
		).rejects.toThrow("Recording decoder output exceeded its limit");

		const header = "#tb 0: 1/90000\n#media_type 0: video\n";
		const errorCases: Array<[string, string]> = [
			[`${header}0, 0, 0, 1, 100\n`, "Invalid decoded recording frame"],
			[
				`${header}0, 0, 0, 0, 100, 0x00000001\n`,
				"Invalid decoded recording frame",
			],
			[
				`${header}0, 0, 0, 1, 0, 0x00000001\n`,
				"Invalid decoded recording frame",
			],
			[
				`${header}0, 0, 0, 1, 100, 0x1234567\n`,
				"Invalid decoded recording frame",
			],
			[
				`${header}0, 0, 0, 1, 100, 0x123456789\n`,
				"Invalid decoded recording frame",
			],
			[
				`${header}0, 0, 0, 1, 100, 0x1234567g\n`,
				"Invalid decoded recording frame",
			],
			[
				`${header}0, 0, 0, 1, 100, 0x1234567G\n`,
				"Invalid decoded recording frame",
			],
			[
				`${header}0, 0, 0, 1, 100, 0x1234567@\n`,
				"Invalid decoded recording frame",
			],
			[
				`${header}0, 0, 0, 1, 100, 0x1234567:\n`,
				"Invalid decoded recording frame",
			],
			[
				`${header}0, 0, 0, 1, 100, 0x00000001\n0, 1, 0, 1, 100, 0x00000002\n`,
				"Decoded recording timestamps are invalid",
			],
			[
				`${header}0, 0, 10, 1, 100, 0x00000001\n0, 1, 5, 1, 100, 0x00000002\n`,
				"Decoded recording timestamps are invalid",
			],
			[
				"0, 0, 0, 1, 100, 0x00000001\n",
				"Decoded recording frame has no stream metadata",
			],
			["#tb 2: 1/90000\n", "Unexpected decoded recording stream"],
			[
				`${header}0,a,SHA256=${"a".repeat(64)}\n`,
				"Invalid decoded recording content digest",
			],
		];

		for (const [input, expectedError] of errorCases) {
			const buf = Buffer.from(input, "utf8");
			await expect(
				referenceReadFrameEvidence(chunkBytes(buf, [32]), false),
			).rejects.toThrow(expectedError);
			await expect(
				readFrameEvidence(
					chunkBytes(buf, [32]),
					new Map<number, DecodedStream>(),
					false,
				),
			).rejects.toThrow(expectedError);
		}
	});
});
