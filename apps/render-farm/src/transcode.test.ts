import { describe, expect, test } from "bun:test";
import http from "node:http";
import { ANNEX_B_PARAMETER_SETS } from "./boxes.test-util";
import { avcC, buildHeader } from "./mp4";
import {
	canRemux,
	canRemuxStream,
	encodedSeconds,
	MAX_DECODE_PIXELS,
	probeArgs,
	probeMoovRemux,
	remuxArgs,
	sourceSizeError,
	streamProbeArgs,
	transcodeArgs,
} from "./transcode";

describe("transcodeArgs", () => {
	test("NVENC keeps frames on the GPU and forces one-second IDR frames", () => {
		const args = transcodeArgs("https://in", "/tmp/out.mp4", 1, "h264_nvenc");
		expect(
			args.slice(args.indexOf("-hwaccel"), args.indexOf("-hwaccel") + 2),
		).toEqual(["-hwaccel", "cuda"]);
		expect(args).toContain("expr:gte(t,n_forced*1)");
		expect(
			args.slice(args.indexOf("-forced-idr"), args.indexOf("-forced-idr") + 2),
		).toEqual(["-forced-idr", "1"]);
		expect(args.slice(args.indexOf("-bf"), args.indexOf("-bf") + 2)).toEqual([
			"-bf",
			"0",
		]);
		expect(
			args.slice(args.indexOf("-fps_mode"), args.indexOf("-fps_mode") + 2),
		).toEqual(["-fps_mode", "passthrough"]);
		expect(args.at(-1)).toBe("/tmp/out.mp4");
		expect(args.slice(-3, -1)).toEqual(["-movflags", "+faststart"]);
	});

	test("a CPU encoder drops the GPU options", () => {
		const args = transcodeArgs("https://in", "/tmp/out.mp4", 2, "libx264");
		expect(args).not.toContain("-hwaccel");
		expect(args).not.toContain("-forced-idr");
		expect(args).toContain("expr:gte(t,n_forced*2)");
	});
});

describe("encodedSeconds", () => {
	test("reads ffmpeg progress output times", () => {
		expect(encodedSeconds("out_time_us=2500000")).toBe(2.5);
		expect(encodedSeconds("out_time_ms=1000000")).toBe(1);
		expect(encodedSeconds("frame=12")).toBeNull();
		expect(encodedSeconds("out_time=00:00:01.000000")).toBeNull();
	});
});

describe("canRemux", () => {
	const packets = (codec: string, keyframes: number[], end: number) =>
		[
			`codec_name=${codec}|pix_fmt=yuv420p|has_b_frames=0`,
			...Array.from({ length: end * 10 + 1 }, (_, index) => {
				const time = index / 10;
				return `pts_time=${time.toFixed(6)}|dts_time=${time.toFixed(6)}|flags=${keyframes.includes(time) ? "K__" : "___"}`;
			}),
		].join("\n");

	test("copies H.264 with keyframes at most four seconds apart", () => {
		expect(canRemux(packets("h264", [0, 2, 4, 6, 8], 10))).toBe(true);
	});

	test("re-encodes WebM codecs and sparse keyframes", () => {
		expect(canRemux(packets("vp8", [0, 1, 2], 3))).toBe(false);
		expect(canRemux(packets("h264", [0], 10))).toBe(false);
		expect(canRemux(packets("h264", [0, 2, 4], 10))).toBe(false);
	});

	test("rejects H.264 outside 4:2:0 and sources with no keyframes", () => {
		expect(
			canRemux(packets("h264", [0, 2], 3).replace("yuv420p", "yuv444p")),
		).toBe(false);
		expect(canRemux(packets("h264", [], 3))).toBe(false);
	});

	test("re-encodes reordered frames even with frequent keyframes", () => {
		const source = packets("h264", [0, 1, 2], 3);
		expect(canRemux(source.replace("has_b_frames=0", "has_b_frames=2"))).toBe(
			false,
		);
		expect(canRemux(source.replace("dts_time=0.000000", "dts_time=-0.1"))).toBe(
			false,
		);
	});

	test("unknown stream properties or timestamps cannot bypass re-encoding", () => {
		const source = packets("h264", [0, 1, 2], 3);
		for (const field of ["pix_fmt=yuv420p|", "|has_b_frames=0"]) {
			expect(canRemux(source.replace(field, ""))).toBe(false);
		}
		for (const value of ["N/A", "", "NaN"]) {
			expect(
				canRemux(source.replace("dts_time=0.100000", `dts_time=${value}`)),
			).toBe(false);
		}
		expect(canRemux(source.replace("dts_time=0.100000|", ""))).toBe(false);
	});
});

describe("source size", () => {
	const probed = (width: number, height: number) =>
		`codec_name=vp8|width=${width}|height=${height}|pix_fmt=yuv420p|has_b_frames=0\npts_time=0.000000|dts_time=0.000000|flags=K__`;

	test("sources up to 40 million pixels are accepted", () => {
		expect(sourceSizeError(probed(1920, 1080))).toBeNull();
		expect(sourceSizeError(probed(8000, 5000))).toBeNull();
		expect(sourceSizeError(probed(16384, 2441))).toBeNull();
		expect(sourceSizeError("codec_name=vp8")).toBeNull();
	});

	test("larger sources are refused with their size", () => {
		expect(sourceSizeError(probed(8000, 5008))).toContain("8000x5008");
		expect(sourceSizeError(probed(16400, 100))).toContain("16400x100");
	});

	test("every ffmpeg run on a source decodes under the pixel limit", () => {
		for (const args of [
			streamProbeArgs("https://in"),
			probeArgs("https://in"),
			remuxArgs("https://in", "/tmp/out.mp4"),
			transcodeArgs("https://in", "/tmp/out.mp4", 1, "h264_nvenc"),
			transcodeArgs("https://in", "/tmp/out.mp4", 1, "libx264"),
		]) {
			const limit = args.indexOf("-max_pixels");
			expect(limit).toBeGreaterThanOrEqual(0);
			expect(args[limit + 1]).toBe(String(MAX_DECODE_PIXELS));
			expect(limit).toBeLessThan(args.indexOf("https://in"));
		}
	});
});

describe("canRemuxStream", () => {
	test("accepts only H.264 yuv420p without B-frame reordering", () => {
		expect(
			canRemuxStream(
				"codec_name=h264|width=1920|height=1080|has_b_frames=0|pix_fmt=yuv420p",
			),
		).toBe(true);
		expect(
			canRemuxStream(
				"codec_name=vp9|width=1920|height=1080|has_b_frames=0|pix_fmt=yuv420p",
			),
		).toBe(false);
		expect(
			canRemuxStream(
				"codec_name=h264|width=1920|height=1080|has_b_frames=2|pix_fmt=yuv420p",
			),
		).toBe(false);
		expect(
			canRemuxStream(
				"codec_name=h264|width=1920|height=1080|has_b_frames=0|pix_fmt=yuv444p",
			),
		).toBe(false);
		expect(canRemuxStream("")).toBe(false);
	});
});

describe("probeMoovRemux over HTTP", () => {
	function makeSyntheticMp4(options: {
		keyframes: number[];
		frameCount: number;
		payloadSize: number;
		moovAtEnd?: boolean;
	}) {
		const sizes = new Uint32Array(options.frameCount).fill(
			Math.max(1, Math.floor(options.payloadSize / options.frameCount)),
		);
		const actualPayload = sizes.reduce((sum, size) => sum + size, 0);
		const header = buildHeader({
			width: 640,
			height: 360,
			fps: 30,
			video: {
				sizes,
				runs: [{ first: 0, count: options.frameCount, offset: 0 }],
				keyframes: Uint32Array.from(options.keyframes),
				avcC: avcC(ANNEX_B_PARAMETER_SETS),
			},
			audio: null,
			payloadSize: actualPayload,
			minimumSize: 0,
		});
		if (!options.moovAtEnd) {
			const file = new Uint8Array(header.byteLength + actualPayload);
			file.set(header, 0);
			return file;
		}
		const view = new DataView(
			header.buffer,
			header.byteOffset,
			header.byteLength,
		);
		const ftypSize = view.getUint32(0);
		const moovSize = view.getUint32(ftypSize);
		const ftyp = header.subarray(0, ftypSize);
		const moov = header.subarray(ftypSize, ftypSize + moovSize);
		const mdatHeader = new Uint8Array(16);
		const mdatView = new DataView(mdatHeader.buffer);
		mdatView.setUint32(0, 1);
		mdatHeader.set(new TextEncoder().encode("mdat"), 4);
		mdatView.setBigUint64(8, BigInt(16 + actualPayload));
		const file = new Uint8Array(
			ftyp.byteLength + mdatHeader.byteLength + actualPayload + moov.byteLength,
		);
		let offset = 0;
		file.set(ftyp, offset);
		offset += ftyp.byteLength;
		file.set(mdatHeader, offset);
		offset += mdatHeader.byteLength + actualPayload;
		file.set(moov, offset);
		return file;
	}

	async function withServer(
		handler: http.RequestListener,
		run: (baseUrl: string) => Promise<void>,
	) {
		const server = http.createServer(handler);
		await new Promise<void>((resolve) =>
			server.listen(0, "127.0.0.1", resolve),
		);
		const { port } = server.address() as { port: number };
		try {
			await run(`http://127.0.0.1:${port}`);
		} finally {
			server.closeAllConnections();
			await new Promise<void>((resolve) => server.close(() => resolve()));
		}
	}

	test("reads faststart and moov-at-end MP4s via Range without downloading mdat", async () => {
		const faststart = makeSyntheticMp4({
			frameCount: 150,
			keyframes: [0, 60, 120],
			payloadSize: 512 * 1024,
		});
		const moovEnd = makeSyntheticMp4({
			frameCount: 150,
			keyframes: [0, 60, 120],
			payloadSize: 512 * 1024,
			moovAtEnd: true,
		});
		const largeGop = makeSyntheticMp4({
			frameCount: 300,
			keyframes: [0],
			payloadSize: 512 * 1024,
		});
		const files: Record<string, Uint8Array> = {
			"/faststart.mp4": faststart,
			"/moov-end.mp4": moovEnd,
			"/large-gop.mp4": largeGop,
		};
		let bytesServed = 0;
		let requestCount = 0;

		await withServer(
			(req, res) => {
				const data = files[req.url ?? ""];
				if (!data) {
					res.writeHead(404);
					res.end();
					return;
				}
				requestCount++;
				const range = req.headers.range?.match(/^bytes=(\d+)-(\d+)$/);
				if (!range) {
					res.writeHead(200, { "content-length": data.byteLength });
					bytesServed += data.byteLength;
					res.end(data);
					return;
				}
				const start = Number(range[1]);
				const end = Math.min(Number(range[2]), data.byteLength - 1);
				const slice = data.subarray(start, end + 1);
				bytesServed += slice.byteLength;
				res.writeHead(206, {
					"content-range": `bytes ${start}-${end}/${data.byteLength}`,
					"content-length": slice.byteLength,
					etag: '"v1"',
				});
				res.end(slice);
			},
			async (baseUrl) => {
				bytesServed = 0;
				requestCount = 0;
				expect(await probeMoovRemux(`${baseUrl}/faststart.mp4`)).toBe(true);
				expect(requestCount).toBe(1);
				expect(bytesServed).toBe(128 * 1024);

				bytesServed = 0;
				requestCount = 0;
				expect(await probeMoovRemux(`${baseUrl}/moov-end.mp4`)).toBe(true);
				expect(requestCount).toBe(2);
				expect(bytesServed).toBeLessThan(160 * 1024);

				bytesServed = 0;
				requestCount = 0;
				expect(await probeMoovRemux(`${baseUrl}/large-gop.mp4`)).toBe(false);
				expect(requestCount).toBe(1);
			},
		);
	});

	test("falls back cleanly when server ignores Range, returns errors, mismatches ETag, or moov exceeds limit", async () => {
		const moovEnd = makeSyntheticMp4({
			frameCount: 150,
			keyframes: [0, 60, 120],
			payloadSize: 512 * 1024,
			moovAtEnd: true,
		});
		let etagCalls = 0;

		await withServer(
			(req, res) => {
				if (req.url === "/no-range") {
					res.writeHead(200, { "content-length": 500 * 1024 * 1024 });
					res.end();
					return;
				}
				if (req.url === "/error") {
					res.writeHead(500);
					res.end();
					return;
				}
				if (req.url === "/etag-change") {
					etagCalls++;
					const range = req.headers.range?.match(/^bytes=(\d+)-(\d+)$/);
					const start = Number(range?.[1] ?? 0);
					const end = Math.min(Number(range?.[2] ?? 0), moovEnd.byteLength - 1);
					const slice = moovEnd.subarray(start, end + 1);
					res.writeHead(206, {
						"content-range": `bytes ${start}-${end}/${moovEnd.byteLength}`,
						"content-length": slice.byteLength,
						etag: etagCalls === 1 ? '"v1"' : '"v2"',
					});
					res.end(slice);
					return;
				}
				res.writeHead(404);
				res.end();
			},
			async (baseUrl) => {
				expect(await probeMoovRemux(`${baseUrl}/no-range`)).toBeNull();
				expect(await probeMoovRemux(`${baseUrl}/error`)).toBeNull();
				expect(await probeMoovRemux(`${baseUrl}/etag-change`)).toBeNull();
				expect(
					await probeMoovRemux(`${baseUrl}/etag-change`, { maxMoovBytes: 64 }),
				).toBeNull();
			},
		);
	});

	test("propagates AbortSignal cancellation instead of swallowing it as fallback", async () => {
		const requestSeen = Promise.withResolvers<void>();
		const release = Promise.withResolvers<void>();

		await withServer(
			(_req, res) => {
				requestSeen.resolve();
				void release.promise.then(() => {
					if (!res.destroyed) res.end();
				});
			},
			async (baseUrl) => {
				const controller = new AbortController();
				const pending = probeMoovRemux(`${baseUrl}/stall`, {
					signal: controller.signal,
				});
				await requestSeen.promise;
				controller.abort(new Error("transcode cancelled"));
				await expect(pending).rejects.toThrow("transcode cancelled");
				release.resolve();
			},
		);
	});
});
