import { describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import {
	consumeInspectorLines,
	readTrackPacketsFromStream,
	type TrackPacketStreamOptions,
} from "../../lib/recording-packet-proof";

function referenceTime(value: string | undefined, base: string): string {
	if (!value || !/^-?\d+$/.test(value))
		throw new Error("Recording packet timestamp is missing");
	const match = /^(\d+)\/(\d+)$/.exec(base);
	if (!match || BigInt(match[1]) <= 0n || BigInt(match[2]) <= 0n)
		throw new Error("Recording packet timebase is invalid");
	const numerator = BigInt(value) * BigInt(match[1]);
	let a = numerator < 0n ? -numerator : numerator;
	let b = BigInt(match[2]);
	while (b) [a, b] = [b, a % b];
	return `${numerator / a}/${BigInt(match[2]) / a}`;
}

async function referenceConsumeInspectorLines(
	chunks: AsyncIterable<unknown>,
	signal: AbortSignal,
	line: (value: string) => void,
): Promise<void> {
	let pending = "";
	for await (const chunk of chunks) {
		if (typeof chunk !== "string")
			throw new Error("Recording packet metadata is invalid");
		pending += chunk;
		let newline = pending.indexOf("\n");
		while (newline !== -1) {
			if (newline > 65536)
				throw new Error("Recording packet metadata exceeds its bound");
			signal.throwIfAborted();
			line(pending.slice(0, newline).replace(/\r$/, ""));
			pending = pending.slice(newline + 1);
			newline = pending.indexOf("\n");
		}
		if (pending.length > 65536)
			throw new Error("Recording packet metadata exceeds its bound");
	}
	if (pending) line(pending);
}

async function referenceReadTrackPackets(
	chunks: AsyncIterable<Uint8Array>,
	options: TrackPacketStreamOptions,
): Promise<{ count: number; packets: string }> {
	const decoder = new TextDecoder("utf-8", { ignoreBOM: true });
	const hash = createHash("sha256");
	const packetHashPattern =
		options.kind === "video"
			? /^murmur3:[a-f0-9]{32}$/
			: /^SHA256:[a-f0-9]{64}$/;
	let count = 0;
	let pendingPacket: Record<string, string> | undefined;

	const commitPacket = (fields: Record<string, string>, nextDts?: string) => {
		let {
			stream_index: _index,
			pts,
			dts,
			duration,
			flags,
			...content
		} = fields;
		const skipSamples = Object.entries(content).find(
			([key]) => key === "skip_samples" || key.endsWith(":skip_samples"),
		)?.[1];
		if (
			duration === "N/A" &&
			count === 0 &&
			options.kind === "audio" &&
			options.codecName === "aac" &&
			pts === dts &&
			/^-?\d+$/.test(dts ?? "") &&
			typeof nextDts === "string" &&
			/^-?\d+$/.test(nextDts) &&
			/^[1-9]\d*$/.test(skipSamples ?? "") &&
			typeof options.sampleRate === "string" &&
			/^[1-9]\d*$/.test(options.sampleRate)
		) {
			const inferred = String(BigInt(nextDts) - BigInt(dts));
			if (
				referenceTime(skipSamples, `1/${options.sampleRate}`) ===
				referenceTime(inferred, options.timeBase)
			) {
				duration = inferred;
			}
		}
		const packetFlags =
			options.kind === "audio" &&
			Object.entries(content).some(
				([key, value]) =>
					(key === "skip_samples" || key.endsWith(":skip_samples")) &&
					/^\d+$/.test(value) &&
					typeof options.sampleRate === "string" &&
					/^\d+$/.test(options.sampleRate) &&
					referenceTime(value, `1/${options.sampleRate}`) ===
						referenceTime(duration, options.timeBase),
			)
				? flags?.replaceAll("D", "_")
				: flags;
		if (
			options.tail &&
			nextDts === undefined &&
			(String(options.tail.size) !== content.size ||
				options.tail.hash !== content.data_hash)
		) {
			throw new Error(
				"Recording audio tail does not match its packet inventory",
			);
		}
		hash.update(
			JSON.stringify({
				n: count++,
				pts: referenceTime(pts, options.timeBase),
				dts: referenceTime(dts, options.timeBase),
				flags: packetFlags,
				content,
			}),
		);
		hash.update("\n");
	};

	const onLine = (line: string) => {
		if (!line.startsWith("packet|"))
			throw new Error("Unexpected recording packet metadata");
		const fields = Object.fromEntries(
			line
				.slice(7)
				.split("|")
				.map((field) => {
					const separator = field.indexOf("=");
					if (separator < 1)
						throw new Error("Invalid recording packet metadata");
					return [field.slice(0, separator), field.slice(separator + 1)];
				}),
		);
		if (
			Number(fields.stream_index) !== options.index ||
			!/^[1-9]\d*$/.test(fields.size ?? "") ||
			!packetHashPattern.test(fields.data_hash ?? "")
		) {
			throw new Error("Recording packet content is incomplete");
		}
		if (pendingPacket) commitPacket(pendingPacket, fields.dts);
		pendingPacket = fields;
	};

	let pending = "";
	for await (const raw of chunks) {
		if (!(raw instanceof Uint8Array))
			throw new Error("Recording packet metadata is invalid");
		pending += decoder.decode(raw, { stream: true });
		let newline = pending.indexOf("\n");
		while (newline !== -1) {
			if (newline > 65536)
				throw new Error("Recording packet metadata exceeds its bound");
			options.signal.throwIfAborted();
			onLine(pending.slice(0, newline).replace(/\r$/, ""));
			pending = pending.slice(newline + 1);
			newline = pending.indexOf("\n");
		}
		if (pending.length > 65536)
			throw new Error("Recording packet metadata exceeds its bound");
	}
	pending += decoder.decode();
	if (pending) onLine(pending);
	if (pendingPacket) commitPacket(pendingPacket);
	if (!count) throw new Error("Recording stream contains no packets");
	return { count, packets: hash.digest("hex") };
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

async function* chunkStrings(
	payload: string,
	chunkSizes: number[],
): AsyncGenerator<string> {
	let offset = 0;
	let step = 0;
	while (offset < payload.length) {
		const size = chunkSizes[step % chunkSizes.length];
		step++;
		if (size === 0) {
			yield "";
			continue;
		}
		const end = Math.min(payload.length, offset + size);
		yield payload.slice(offset, end);
		offset = end;
	}
}

function murmurHash(seed: number): string {
	const part = ((seed + 0x10000000) >>> 0).toString(16).padStart(8, "0");
	return `murmur3:${part}${part}${part}${part}`;
}

function sha256Hash(seed: number): string {
	const part = ((seed + 0x20000000) >>> 0).toString(16).padStart(8, "0");
	return `SHA256:${part.repeat(8)}`;
}

describe("recording-packet-proof streaming parity", () => {
	test("matches reference SHA-256 across 5,000 video packets with edge timestamps, flags, side data, and field orders", async () => {
		const lines: string[] = [];
		const specialPts = [
			"-9223372036854775808",
			"-9007199254740993",
			"-3000",
			"-0",
			"0",
			"0000",
			"1500",
			"9007199254740991",
			"9007199254740992",
			"9223372036854775807",
		];
		for (let i = 0; i < 5000; i++) {
			const pts =
				i < specialPts.length ? specialPts[i] : String((i - 20) * 1500);
			const dts =
				i < specialPts.length
					? specialPts[Math.max(0, i - 1)]
					: String(i % 3 === 0 ? (i - 20) * 1500 : (i - 21) * 1500);
			const size = String(100 + ((i * 997) % 50000));
			const hash = murmurHash(i);
			if (i === 12) {
				lines.push(
					`packet|stream_index=0|pts=${pts}|dts=${dts}|duration=1500|data_hash=${hash}|size=${size}|flags=K__\n`,
				);
			} else if (i === 13) {
				lines.push(
					`packet|stream_index=0|pts=${pts}|dts=${dts}|duration=1500|size=${size}|data_hash=${hash}\n`,
				);
			} else if (i === 14) {
				lines.push(
					`packet|stream_index=0|pts=${pts}|dts=${dts}|duration=1500|size=${size}|flags=|data_hash=${hash}\n`,
				);
			} else if (i === 15) {
				lines.push(
					`packet|stream_index=0|pts=${pts}|dts=${dts}|duration=1500|size=${size}|flags=K"\\—|data_hash=${hash}\n`,
				);
			} else if (i === 16) {
				lines.push(
					`packet|stream_index=0|pts=${pts}|dts=${dts}|duration=1500|size=${size}|flags=K__|data_hash=${hash}|side_data:side_data_type=Display Matrix|side_data:rotation=-90\n`,
				);
			} else if (i === 17) {
				lines.push(
					`packet|stream_index=0|pts=${pts}|dts=${dts}|size=10|size=${size}|flags=___|data_hash=${hash}\n`,
				);
			} else {
				const flags = i % 120 === 0 ? "K__" : "___";
				lines.push(
					`packet|stream_index=0|pts=${pts}|dts=${dts}|duration=1500|size=${size}|flags=${flags}|data_hash=${hash}\n`,
				);
			}
		}
		const payload = Buffer.from(lines.join(""), "utf8");
		const signal = new AbortController().signal;

		for (const timeBase of [
			"1/90000",
			"1001/30000",
			"2/90000",
			"1/10000000000000000000",
		]) {
			const options: TrackPacketStreamOptions = {
				index: 0,
				kind: "video",
				timeBase,
				signal,
			};
			const expected = await referenceReadTrackPackets(
				chunkBytes(payload, [65536]),
				options,
			);
			const actual = await readTrackPacketsFromStream(
				chunkBytes(payload, [65536]),
				options,
			);
			expect(actual.count).toBe(expected.count);
			expect(actual.packets).toBe(expected.packets);

			const withLog = await readTrackPacketsFromStream(
				chunkBytes(payload, [4096]),
				{ ...options, keepLog: true },
			);
			expect(withLog.count).toBe(expected.count);
			expect(withLog.packets).toBe(expected.packets);
			expect(withLog.log?.length).toBe(5000);
		}
	});

	test("matches reference SHA-256 across 3,000 audio packets with AAC priming skip_samples and tail verification", async () => {
		const lines: string[] = [];
		const lastSize = 317;
		const lastHash = sha256Hash(2999);
		for (let i = 0; i < 3000; i++) {
			const pts = String((i - 1) * 1024);
			const size = String(i === 2999 ? lastSize : 200 + (i % 150));
			const hash = i === 2999 ? lastHash : sha256Hash(i);
			if (i === 0) {
				lines.push(
					`packet|stream_index=1|pts=${pts}|dts=${pts}|duration=N/A|size=${size}|flags=K_D|data_hash=${hash}|side_data:side_data_type=Skip Samples|side_data:skip_samples=1024\n`,
				);
			} else if (i === 1) {
				lines.push(
					`packet|stream_index=1|pts=${pts}|dts=${pts}|duration=1024|size=${size}|flags=K_D|data_hash=${hash}|side_data:skip_samples=512\n`,
				);
			} else {
				lines.push(
					`packet|stream_index=1|pts=${pts}|dts=${pts}|duration=1024|size=${size}|flags=K__|data_hash=${hash}\n`,
				);
			}
		}
		const payload = Buffer.from(lines.join(""), "utf8");
		const signal = new AbortController().signal;
		const options: TrackPacketStreamOptions = {
			index: 1,
			kind: "audio",
			timeBase: "1/48000",
			codecName: "aac",
			sampleRate: "48000",
			tail: { size: lastSize, hash: lastHash },
			signal,
		};

		const expected = await referenceReadTrackPackets(
			chunkBytes(payload, [16384]),
			options,
		);
		const actual = await readTrackPacketsFromStream(
			chunkBytes(payload, [16384]),
			options,
		);
		expect(actual.count).toBe(expected.count);
		expect(actual.packets).toBe(expected.packets);

		await expect(
			readTrackPacketsFromStream(chunkBytes(payload, [16384]), {
				...options,
				tail: { size: lastSize + 1, hash: lastHash },
			}),
		).rejects.toThrow(
			"Recording audio tail does not match its packet inventory",
		);

		await expect(
			readTrackPacketsFromStream(chunkBytes(payload, [16384]), {
				...options,
				tail: { size: lastSize, hash: sha256Hash(0) },
			}),
		).rejects.toThrow(
			"Recording audio tail does not match its packet inventory",
		);
	});

	test("produces bit-exact digests across pathological chunk boundaries, CRLF splits, UTF-8 splits, and giant chunks", async () => {
		const lines: string[] = [];
		for (let i = 0; i < 40; i++) {
			const ending = i % 3 === 0 ? "\r\n" : i % 3 === 1 ? "\n" : "\r\r\n";
			const extra =
				i === 7
					? "|side_data:note=café—🚀"
					: i % 3 === 2
						? "|side_data:note=trailing-cr"
						: "";
			const line = `packet|stream_index=0|pts=${i * 1500}|dts=${i * 1500}|duration=1500|size=${500 + i}|flags=K__|data_hash=${murmurHash(i)}${extra}`;
			lines.push(i === 39 ? line : `${line}${ending}`);
		}
		const payload = Buffer.from(lines.join(""), "utf8");
		const signal = new AbortController().signal;
		const options: TrackPacketStreamOptions = {
			index: 0,
			kind: "video",
			timeBase: "1/90000",
			signal,
		};

		const expected = await referenceReadTrackPackets(
			chunkBytes(payload, [payload.byteLength]),
			options,
		);

		const crIndex = payload.indexOf(13);
		const splitAtCrlf = [
			payload.subarray(0, crIndex + 1),
			payload.subarray(crIndex + 1),
		];
		async function* yieldFixed(parts: Uint8Array[]) {
			for (const part of parts) yield part;
		}

		const patterns: Array<[string, AsyncIterable<Uint8Array>]> = [
			["1-byte chunks", chunkBytes(payload, [1])],
			["7-byte chunks", chunkBytes(payload, [7])],
			["empty + odd chunks", chunkBytes(payload, [0, 3, 0, 17, 1, 0, 29])],
			["CRLF split", yieldFixed(splitAtCrlf)],
			["single full buffer", chunkBytes(payload, [payload.byteLength])],
		];

		for (const [_name, stream] of patterns) {
			const actual = await readTrackPacketsFromStream(stream, options);
			expect(actual.count).toBe(expected.count);
			expect(actual.packets).toBe(expected.packets);
		}

		const giantLines: string[] = [];
		for (let i = 0; i < 12_000; i++) {
			giantLines.push(
				`packet|stream_index=0|pts=${i * 1500}|dts=${i * 1500}|duration=1500|size=${1000 + i}|flags=K__|data_hash=${murmurHash(i)}\n`,
			);
		}
		const giantBuf = Buffer.from(giantLines.join(""), "ascii");
		const giantExpected = await referenceReadTrackPackets(
			chunkBytes(giantBuf, [giantBuf.byteLength]),
			options,
		);
		const giantActual = await readTrackPacketsFromStream(
			chunkBytes(giantBuf, [giantBuf.byteLength]),
			options,
		);
		expect(giantActual.count).toBe(giantExpected.count);
		expect(giantActual.packets).toBe(giantExpected.packets);
	});

	test("consumeInspectorLines matches reference on CRLF splits, double CR, no trailing newline, bounds, and abort", async () => {
		const text = "alpha\r\nbeta\r\r\ngamma\n\ndelta\r";
		const signal = new AbortController().signal;
		for (const sizes of [[1], [2], [7], [0, 3, 0, 5], [text.length]]) {
			const expected: string[] = [];
			const actual: string[] = [];
			await referenceConsumeInspectorLines(
				chunkStrings(text, sizes),
				signal,
				(line) => expected.push(line),
			);
			await consumeInspectorLines(chunkStrings(text, sizes), signal, (line) =>
				actual.push(line),
			);
			expect(actual).toEqual(expected);
		}

		const exactLimit = `${"a".repeat(65536)}\n`;
		const collected: string[] = [];
		await consumeInspectorLines(
			chunkStrings(exactLimit, [10000]),
			signal,
			(line) => collected.push(line),
		);
		expect(collected).toEqual(["a".repeat(65536)]);

		await expect(
			consumeInspectorLines(
				chunkStrings(`${"a".repeat(65537)}\n`, [10000]),
				signal,
				() => {},
			),
		).rejects.toThrow("Recording packet metadata exceeds its bound");

		await expect(
			consumeInspectorLines(
				chunkStrings("a".repeat(65537), [10000]),
				signal,
				() => {},
			),
		).rejects.toThrow("Recording packet metadata exceeds its bound");

		const controller = new AbortController();
		let seen = 0;
		await expect(
			consumeInspectorLines(
				chunkStrings("one\ntwo\nthree\nfour\n", [100]),
				controller.signal,
				() => {
					seen++;
					if (seen === 2) controller.abort(new Error("stopped"));
				},
			),
		).rejects.toThrow("stopped");
		expect(seen).toBe(2);
	});

	test("matches reference errors and error precedence across malformed packets and SWAR hex boundaries", async () => {
		const signal = new AbortController().signal;
		const baseOptions: TrackPacketStreamOptions = {
			index: 0,
			kind: "video",
			timeBase: "1/90000",
			signal,
		};

		const badCases: Array<[string, string]> = [
			["", "Recording stream contains no packets"],
			["\n", "Unexpected recording packet metadata"],
			["notapacket|stream_index=0\n", "Unexpected recording packet metadata"],
			["packet|\n", "Invalid recording packet metadata"],
			["packet|stream_index=0|badfield\n", "Invalid recording packet metadata"],
			["packet|=0\n", "Invalid recording packet metadata"],
			[
				`packet|stream_index=1|pts=0|dts=0|duration=1|size=10|flags=K__|data_hash=${murmurHash(0)}\n`,
				"Recording packet content is incomplete",
			],
			[
				`packet|stream_index=0|pts=0|dts=0|duration=1|size=0|flags=K__|data_hash=${murmurHash(0)}\n`,
				"Recording packet content is incomplete",
			],
			[
				`packet|stream_index=0|pts=0|dts=0|duration=1|size=012|flags=K__|data_hash=${murmurHash(0)}\n`,
				"Recording packet content is incomplete",
			],
			[
				"packet|stream_index=0|pts=0|dts=0|duration=1|size=10|flags=K__|data_hash=murmur3:0123456789ABCDEF0123456789abcdef\n",
				"Recording packet content is incomplete",
			],
			[
				"packet|stream_index=0|pts=0|dts=0|duration=1|size=10|flags=K__|data_hash=murmur3:0123456789abcdef0123456789abcdeg\n",
				"Recording packet content is incomplete",
			],
			[
				"packet|stream_index=0|pts=0|dts=0|duration=1|size=10|flags=K__|data_hash=murmur3:0123456789abcdef0123456789abcde`\n",
				"Recording packet content is incomplete",
			],
			[
				`packet|stream_index=0|pts=N/A|dts=0|duration=1|size=10|flags=K__|data_hash=${murmurHash(0)}\n`,
				"Recording packet timestamp is missing",
			],
			[
				`packet|stream_index=0|pts=0|dts=N/A|duration=1|size=10|flags=K__|data_hash=${murmurHash(0)}\n`,
				"Recording packet timestamp is missing",
			],
			[
				`packet|stream_index=0|pts=N/A|dts=0|duration=1|size=10|flags=K__|data_hash=${murmurHash(0)}\npacket|stream_index=0|pts=1|dts=1|duration=1|size=0|flags=K__|data_hash=${murmurHash(1)}\n`,
				"Recording packet content is incomplete",
			],
			[
				`packet|stream_index=0|pts=0|dts=0|duration=1|size=10|flags=K__|data_hash=${murmurHash(0)}|${"x=".padEnd(65537, "a")}\n`,
				"Recording packet metadata exceeds its bound",
			],
		];

		for (const [input, expectedMessage] of badCases) {
			const buf = Buffer.from(input, "utf8");
			await expect(
				referenceReadTrackPackets(chunkBytes(buf, [64]), baseOptions),
			).rejects.toThrow(expectedMessage);
			await expect(
				readTrackPacketsFromStream(chunkBytes(buf, [64]), baseOptions),
			).rejects.toThrow(expectedMessage);
		}

		for (const badChar of ["/", ":", "`", "g", "A", "F", "\x80"]) {
			for (const pos of [0, 1, 2, 3, 15, 31]) {
				const hex = "0".repeat(pos) + badChar + "0".repeat(31 - pos);
				const line = Buffer.from(
					`packet|stream_index=0|pts=0|dts=0|duration=1|size=10|flags=K__|data_hash=murmur3:${hex}\n`,
					"latin1",
				);
				await expect(
					readTrackPacketsFromStream(chunkBytes(line, [256]), baseOptions),
				).rejects.toThrow("Recording packet content is incomplete");
			}
			for (const pos of [0, 1, 2, 3, 31, 63]) {
				const hex = "a".repeat(pos) + badChar + "a".repeat(63 - pos);
				const line = Buffer.from(
					`packet|stream_index=1|pts=0|dts=0|duration=1|size=10|flags=K__|data_hash=SHA256:${hex}\n`,
					"latin1",
				);
				await expect(
					readTrackPacketsFromStream(chunkBytes(line, [256]), {
						index: 1,
						kind: "audio",
						timeBase: "1/48000",
						signal,
					}),
				).rejects.toThrow("Recording packet content is incomplete");
			}
		}

		const audioTailMismatch = Buffer.from(
			`packet|stream_index=1|pts=N/A|dts=0|duration=1024|size=100|flags=K__|data_hash=${sha256Hash(0)}\n`,
			"ascii",
		);
		const audioOptions: TrackPacketStreamOptions = {
			index: 1,
			kind: "audio",
			timeBase: "1/48000",
			tail: { size: 999, hash: sha256Hash(1) },
			signal,
		};
		await expect(
			referenceReadTrackPackets(
				chunkBytes(audioTailMismatch, [64]),
				audioOptions,
			),
		).rejects.toThrow(
			"Recording audio tail does not match its packet inventory",
		);
		await expect(
			readTrackPacketsFromStream(
				chunkBytes(audioTailMismatch, [64]),
				audioOptions,
			),
		).rejects.toThrow(
			"Recording audio tail does not match its packet inventory",
		);
	});
});
