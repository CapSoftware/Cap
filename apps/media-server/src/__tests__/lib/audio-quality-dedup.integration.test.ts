import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import {
	chmod,
	lstat,
	mkdir,
	mkdtemp,
	readdir,
	readFile,
	rm,
	writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import {
	createAudioQualityCandidate,
	measureAudioQuality,
} from "../../lib/audio-quality";
import { uploadFileToStorage } from "../../lib/media-video";
import { verifyRemoteRecordingBytes } from "../../lib/recording-verification";

let directory: string;
const audioQualityModule = fileURLToPath(
	new URL("../../lib/audio-quality.ts", import.meta.url),
);

async function runCmd(args: string[], env?: Record<string, string>) {
	const proc = Bun.spawn(args, {
		stdout: "pipe",
		stderr: "pipe",
		stdin: "ignore",
		...(env ? { env } : {}),
	});
	const [stdout, stderr, code] = await Promise.all([
		new Response(proc.stdout).text(),
		new Response(proc.stderr).text(),
		proc.exited,
	]);
	if (code !== 0) throw new Error(stderr || `Exited ${code}`);
	return { stdout, stderr };
}

async function generateMp4(
	name: string,
	options: {
		duration?: number;
		rate?: number;
		audioExpr?: string;
		audioFilter?: string;
		outputTsOffset?: number;
		includeVideo?: boolean;
	} = {},
) {
	const duration = options.duration ?? 3;
	const rate = options.rate ?? 48000;
	const expr = options.audioExpr ?? "0.02*sin(2*PI*440*t)";
	const includeVideo = options.includeVideo ?? true;
	const path = join(directory, name);
	const args = [
		"ffmpeg",
		"-v",
		"error",
		"-y",
		...(includeVideo
			? [
					"-f",
					"lavfi",
					"-i",
					`testsrc2=size=160x90:rate=15:duration=${duration}`,
				]
			: []),
		"-f",
		"lavfi",
		"-i",
		`aevalsrc=${expr}:s=${rate}:d=${duration}`,
		...(includeVideo ? ["-c:v", "libx264", "-preset", "ultrafast"] : []),
		"-c:a",
		"aac",
		"-b:a",
		"192k",
		...(options.audioFilter ? ["-af", options.audioFilter] : []),
		...(options.outputTsOffset !== undefined
			? ["-output_ts_offset", String(options.outputTsOffset)]
			: []),
		"-threads",
		"1",
		"-movflags",
		"+faststart",
		path,
	];
	await runCmd(args);
	return path;
}

async function referenceMeasure(path: string) {
	const probed = JSON.parse(
		(
			await runCmd([
				"ffprobe",
				"-v",
				"error",
				"-show_streams",
				"-of",
				"json",
				path,
			])
		).stdout,
	) as {
		streams: Array<{
			codec_type: string;
			duration?: string;
			channels?: number;
			sample_rate?: string;
		}>;
	};
	const stream = probed.streams.find((s) => s.codec_type === "audio");
	if (!stream) throw new Error("Missing audio stream");
	const { stderr } = await runCmd([
		"ffmpeg",
		"-hide_banner",
		"-nostdin",
		"-nostats",
		"-filter_threads",
		"1",
		"-threads",
		"1",
		"-i",
		path,
		"-map",
		"0:a:0",
		"-af",
		"astats=measure_perchannel=none:measure_overall=Number_of_samples,loudnorm=I=-16:TP=-2:LRA=11:dual_mono=true:print_format=json",
		"-f",
		"null",
		"-",
	]);
	const values = JSON.parse(
		stderr.slice(stderr.lastIndexOf("{"), stderr.lastIndexOf("}") + 1),
	) as { input_i: string; input_tp: string; input_lra: string };
	return {
		lufs: Number(values.input_i),
		truePeak: Number(values.input_tp),
		lra: Number(values.input_lra),
		duration: Number(stream.duration),
		channels: stream.channels ?? 0,
		sampleRate: Number(stream.sample_rate),
		sampleCount: Number(stderr.match(/Number of samples: (\d+)/)?.[1]),
	};
}

const sha256Hex = (bytes: Uint8Array) =>
	createHash("sha256").update(bytes).digest("hex");
const md5Etag = (bytes: Uint8Array) =>
	`"${createHash("md5").update(bytes).digest("hex")}"`;

beforeAll(async () => {
	directory = await mkdtemp(join(tmpdir(), "cap-audio-dedup-test-"));
});

afterAll(async () => {
	await rm(directory, { recursive: true, force: true });
});

describe("audio quality deduplication and exact parity", () => {
	test.each([
		{
			name: "parity-mono-48k.mp4",
			rate: 48000,
			expr: "(0.004+0.025*sin(2*PI*0.4*t)*sin(2*PI*0.4*t))*sin(2*PI*440*t)",
		},
		{
			name: "parity-stereo-44k.mp4",
			rate: 44100,
			expr: "0.01*sin(2*PI*220*t)+0.01*sin(2*PI*880*t)|0.01*sin(2*PI*330*t)+0.01*sin(2*PI*1100*t)",
		},
	])(
		"matches reference measurements, hashes, and pre-verified source for $name",
		async ({ name, rate, expr }) => {
			const source = await generateMp4(name, { rate, audioExpr: expr });
			const sourceBytes = await readFile(source);
			const expectedSourceSha256 = sha256Hex(sourceBytes);
			const sourceStat = await lstat(source, { bigint: true });

			const refInput = await referenceMeasure(source);
			const measured = await measureAudioQuality(
				source,
				AbortSignal.timeout(30_000),
			);
			expect(measured).toEqual(refInput);

			const standard = await createAudioQualityCandidate(source, {
				mode: "shadow",
				profile: "levels",
			});
			expect(standard.status).toBe("shadow-candidate");
			if (standard.status !== "shadow-candidate") return;

			const preverified = await createAudioQualityCandidate(source, {
				mode: "shadow",
				profile: "levels",
				verifiedSource: {
					sha256: expectedSourceSha256,
					stat: sourceStat,
				},
			});
			expect(preverified.status).toBe("shadow-candidate");
			if (preverified.status !== "shadow-candidate") {
				await standard.cleanup();
				return;
			}

			try {
				const standardOutBytes = await readFile(standard.path);
				const preverifiedOutBytes = await readFile(preverified.path);
				const refOutput = await referenceMeasure(standard.path);

				expect(standard.validationFailures).toEqual([]);
				expect(standard.input).toEqual(refInput);
				expect(standard.output).toEqual(refOutput);
				expect(standard.sourceSha256).toBe(expectedSourceSha256);
				expect(standard.outputSha256).toBe(sha256Hex(standardOutBytes));
				expect(standard.outputContentIdentity).toBe(md5Etag(standardOutBytes));

				expect(preverified.sourceSha256).toBe(standard.sourceSha256);
				expect(preverified.outputSha256).toBe(standard.outputSha256);
				expect(preverified.outputContentIdentity).toBe(
					standard.outputContentIdentity,
				);
				expect(preverified.input).toEqual(standard.input);
				expect(preverified.output).toEqual(standard.output);
				expect(preverifiedOutBytes.equals(standardOutBytes)).toBe(true);
			} finally {
				await Promise.all([standard.cleanup(), preverified.cleanup()]);
			}
		},
	);

	test("ignores stale verifiedSource metadata and recomputes the true source SHA-256", async () => {
		const source = await generateMp4("stale-verified.mp4");
		const expectedSourceSha256 = sha256Hex(await readFile(source));
		const stat = await lstat(source, { bigint: true });
		const staleStat = {
			dev: stat.dev,
			ino: stat.ino,
			size: stat.size + 1n,
			mtimeNs: stat.mtimeNs,
			ctimeNs: stat.ctimeNs,
			isFile: () => true,
		};
		const result = await createAudioQualityCandidate(source, {
			mode: "shadow",
			profile: "levels",
			verifiedSource: {
				sha256: "0".repeat(64),
				stat: staleStat,
			},
		});
		expect(result.status).toBe("shadow-candidate");
		if (result.status !== "shadow-candidate") return;
		try {
			expect(result.sourceSha256).toBe(expectedSourceSha256);
		} finally {
			await result.cleanup();
		}
	});

	test("avoids redundant HTTP re-download on a real local server with S3 MD5 ETag while preserving corruption detection and opaque-ETag fallback", async () => {
		const source = await generateMp4("http-verify.mp4");
		const candidate = await createAudioQualityCandidate(source, {
			mode: "shadow",
			profile: "levels",
		});
		expect(candidate.status).toBe("shadow-candidate");
		if (candidate.status !== "shadow-candidate") return;

		let mode: "md5" | "md5-corrupt" | "opaque" = "md5";
		let stored: Uint8Array<ArrayBuffer> | undefined;
		let storedEtag = "";
		let fullGets = 0;
		let rangeBytes = 0;
		let fullGetBytes = 0;

		const server = Bun.serve({
			hostname: "127.0.0.1",
			port: 0,
			async fetch(request) {
				if (request.method === "PUT") {
					const bytes = new Uint8Array(await request.arrayBuffer());
					if (mode === "md5-corrupt") bytes[0] ^= 1;
					stored = bytes;
					storedEtag = mode === "opaque" ? '"kms-opaque"' : md5Etag(bytes);
					return new Response(null, {
						status: 200,
						headers: { ETag: storedEtag },
					});
				}
				if (!stored) return new Response(null, { status: 404 });
				if (request.headers.get("if-match") !== storedEtag)
					return new Response(null, { status: 412 });
				if (request.headers.get("range") === "bytes=0-0") {
					rangeBytes += 1;
					return new Response(stored.subarray(0, 1), {
						status: 206,
						headers: {
							ETag: storedEtag,
							"Content-Length": "1",
							"Content-Range": `bytes 0-0/${stored.byteLength}`,
						},
					});
				}
				fullGets += 1;
				fullGetBytes += stored.byteLength;
				return new Response(stored, {
					status: 200,
					headers: {
						ETag: storedEtag,
						"Content-Length": String(stored.byteLength),
						"Content-Type": "video/mp4",
					},
				});
			},
		});

		const url = `http://127.0.0.1:${server.port}/candidate.mp4`;
		const outputSize = Bun.file(candidate.path).size;

		try {
			const md5Receipt = await uploadFileToStorage(
				candidate.path,
				{ type: "put", url, ifNoneMatch: "*" },
				"video/mp4",
			);
			expect(md5Receipt.objectIdentity).toBe(candidate.outputContentIdentity);
			const md5Verified = await verifyRemoteRecordingBytes(url, {
				expectedSha256: candidate.outputSha256,
				expectedFileSize: outputSize,
				expectedObjectIdentity: md5Receipt.objectIdentity ?? "",
				uploadedContentIdentity: candidate.outputContentIdentity,
			});
			expect(md5Verified.remoteSha256).toBe(candidate.outputSha256);
			expect(md5Verified.fileSize).toBe(outputSize);
			expect(fullGets).toBe(0);
			expect(fullGetBytes).toBe(0);
			expect(rangeBytes).toBe(1);

			mode = "md5-corrupt";
			fullGets = 0;
			rangeBytes = 0;
			fullGetBytes = 0;
			const corruptReceipt = await uploadFileToStorage(
				candidate.path,
				{ type: "put", url, ifNoneMatch: "*" },
				"video/mp4",
			);
			expect(corruptReceipt.objectIdentity).not.toBe(
				candidate.outputContentIdentity,
			);
			await expect(
				verifyRemoteRecordingBytes(url, {
					expectedSha256: candidate.outputSha256,
					expectedFileSize: outputSize,
					expectedObjectIdentity: corruptReceipt.objectIdentity ?? "",
					uploadedContentIdentity: candidate.outputContentIdentity,
				}),
			).rejects.toThrow("bytes do not match");
			expect(fullGets).toBe(1);

			mode = "opaque";
			fullGets = 0;
			rangeBytes = 0;
			fullGetBytes = 0;
			const opaqueReceipt = await uploadFileToStorage(
				candidate.path,
				{ type: "put", url, ifNoneMatch: "*" },
				"video/mp4",
			);
			const opaqueVerified = await verifyRemoteRecordingBytes(url, {
				expectedSha256: candidate.outputSha256,
				expectedFileSize: outputSize,
				expectedObjectIdentity: opaqueReceipt.objectIdentity ?? "",
				uploadedContentIdentity: candidate.outputContentIdentity,
			});
			expect(opaqueVerified.remoteSha256).toBe(candidate.outputSha256);
			expect(fullGets).toBe(1);
			expect(fullGetBytes).toBe(outputSize);
			expect(rangeBytes).toBe(2);
		} finally {
			await server.stop(true);
			await candidate.cleanup();
		}
	});

	test("eliminates duplicate ffprobe, frame-decode, and standalone xerror passes", async () => {
		const eligible = await generateMp4("count-eligible.mp4", {
			includeVideo: false,
		});
		const offset = await generateMp4("count-offset.mp4", {
			includeVideo: false,
			outputTsOffset: 2,
		});
		const binDir = await mkdtemp(join(directory, "shim-bin-"));
		const logDir = join(binDir, "logs");
		await mkdir(logDir);
		const realFfmpeg = Bun.which("ffmpeg");
		const realFfprobe = Bun.which("ffprobe");
		if (!realFfmpeg || !realFfprobe) throw new Error("ffmpeg/ffprobe missing");

		const makeShim = async (name: string, target: string) => {
			const shimPath = join(binDir, name);
			await writeFile(
				shimPath,
				`#!/bin/sh\nprintf '%s %s\\n' "${name}" "$*" > "${logDir}/${name}-$$.log"\nexec "${target}" "$@"\n`,
			);
			await chmod(shimPath, 0o755);
		};
		await Promise.all([
			makeShim("ffmpeg", realFfmpeg),
			makeShim("ffprobe", realFfprobe),
		]);

		const readLoggedCalls = async () => {
			const entries = await readdir(logDir);
			const lines = await Promise.all(
				entries.map((entry) => readFile(join(logDir, entry), "utf8")),
			);
			return lines.map((line) => line.trim()).filter(Boolean);
		};
		const clearLoggedCalls = async () => {
			const entries = await readdir(logDir);
			await Promise.all(
				entries.map((entry) => rm(join(logDir, entry), { force: true })),
			);
		};

		const env: Record<string, string> = {};
		for (const [key, value] of Object.entries(process.env)) {
			if (value !== undefined) env[key] = value;
		}
		env.PATH = `${binDir}:${env.PATH ?? ""}`;

		await runCmd(
			[
				process.execPath,
				"-e",
				`import { createAudioQualityCandidate } from ${JSON.stringify(audioQualityModule)};
const res = await createAudioQualityCandidate(${JSON.stringify(eligible)}, { mode: "shadow", profile: "levels" });
if (res.status !== "shadow-candidate") throw new Error(res.reason);
await res.cleanup();`,
			],
			env,
		);
		const eligibleCalls = await readLoggedCalls();
		const ffprobeStreams = eligibleCalls.filter(
			(line) => line.startsWith("ffprobe ") && line.includes("-show_streams"),
		);
		const ffprobeFrames = eligibleCalls.filter(
			(line) =>
				line.startsWith("ffprobe ") &&
				line.includes("frame=pts_time,nb_samples"),
		);
		const ffmpegCalls = eligibleCalls.filter((line) =>
			line.startsWith("ffmpeg "),
		);
		expect(ffprobeStreams).toHaveLength(2);
		expect(ffprobeFrames).toHaveLength(0);
		expect(ffmpegCalls).toHaveLength(3);
		expect(ffmpegCalls.some((line) => line.includes("-xerror"))).toBe(true);

		await clearLoggedCalls();
		await runCmd(
			[
				process.execPath,
				"-e",
				`import { createAudioQualityCandidate } from ${JSON.stringify(audioQualityModule)};
const res = await createAudioQualityCandidate(${JSON.stringify(offset)}, { mode: "shadow", profile: "levels" });
if (res.status !== "unchanged" || res.reason !== "source-start-offset") throw new Error(JSON.stringify(res));`,
			],
			env,
		);
		const offsetCalls = await readLoggedCalls();
		expect(
			offsetCalls.filter((line) => line.startsWith("ffprobe ")),
		).toHaveLength(1);
		expect(
			offsetCalls.filter((line) => line.startsWith("ffmpeg ")),
		).toHaveLength(0);
	});

	test("detects a tiny 2-sample PTS discontinuity via inline ashowinfo tracking", async () => {
		const tinyGap = await generateMp4("tiny-2-sample-gap.mp4", {
			audioFilter: "asetpts=PTS+if(gte(T\\,1)\\,2\\,0)",
		});
		const result = await createAudioQualityCandidate(tinyGap, {
			mode: "shadow",
			profile: "levels",
		});
		expect(result).toEqual({
			status: "unchanged",
			reason: "source-timeline-discontinuous",
		});
	});
});
