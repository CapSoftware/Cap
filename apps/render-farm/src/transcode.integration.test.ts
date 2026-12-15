import { expect, test } from "bun:test";
import {
	createReadStream,
	mkdtempSync,
	readFileSync,
	rmSync,
	statSync,
	writeFileSync,
} from "node:fs";
import http from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { child, parseBoxes } from "./boxes.test-util";
import {
	canRemux,
	decideRemux,
	probeArgs,
	sourceSizeError,
	transcodeArgs,
} from "./transcode";

test.skipIf(!Bun.which("ffmpeg") || !Bun.which("ffprobe")).each([
	[641, 360],
	[640, 361],
	[641, 361],
])("CPU transcodes accept %i × %i recordings", (width, height) => {
	const directory = mkdtempSync(join(tmpdir(), "cap-transcode-"));
	const input = join(directory, "input.webm");
	const output = join(directory, "output.mp4");
	try {
		const generated = Bun.spawnSync([
			"ffmpeg",
			"-v",
			"error",
			"-f",
			"lavfi",
			"-i",
			`testsrc=size=${width}x${height}:rate=10`,
			"-t",
			"1",
			"-pix_fmt",
			"yuv420p",
			"-c:v",
			"libvpx",
			"-deadline",
			"realtime",
			input,
		]);
		expect(generated.exitCode, generated.stderr.toString()).toBe(0);
		const encoded = Bun.spawnSync([
			"ffmpeg",
			...transcodeArgs(input, output, 1, "libx264"),
		]);
		expect(encoded.exitCode, encoded.stderr.toString()).toBe(0);
		const decoded = Bun.spawnSync([
			"ffprobe",
			"-v",
			"error",
			"-count_frames",
			"-show_entries",
			"stream=width,height,nb_read_frames,duration",
			"-of",
			"json",
			output,
		]);
		expect(decoded.exitCode, decoded.stderr.toString()).toBe(0);
		expect(decoded.stderr.toString()).toBe("");
		expect(JSON.parse(decoded.stdout.toString())).toMatchObject({
			streams: [
				{
					width: Math.ceil(width / 2) * 2,
					height: Math.ceil(height / 2) * 2,
					nb_read_frames: "10",
					duration: "1.000000",
				},
			],
		});
	} finally {
		rmSync(directory, { recursive: true, force: true });
	}
});

function injectCttsIntoFaststartMp4(mp4: Uint8Array, offsetTicks: number) {
	const top = parseBoxes(mp4);
	const moov = top.find((b) => b.type === "moov");
	if (!moov) throw new Error("missing moov");
	const trak = parseBoxes(moov.body).find((b) => b.type === "trak");
	const mdia = trak && child(trak, "mdia");
	const minf = mdia && child(mdia, "minf");
	const stbl = minf && child(minf, "stbl");
	const stsz = stbl && child(stbl, "stsz");
	const stco = stbl && child(stbl, "stco");
	if (!trak || !mdia || !minf || !stbl || !stsz || !stco) {
		throw new Error("missing sample table boxes");
	}
	const sampleCount = new DataView(
		stsz.body.buffer,
		stsz.body.byteOffset,
		stsz.body.byteLength,
	).getUint32(8);
	const ctts = new Uint8Array(24);
	const cttsView = new DataView(ctts.buffer);
	cttsView.setUint32(0, 24);
	ctts.set(new TextEncoder().encode("ctts"), 4);
	cttsView.setUint32(12, 1);
	cttsView.setUint32(16, sampleCount);
	cttsView.setUint32(20, offsetTicks);

	const insertAt = stbl.body.byteOffset + stbl.body.byteLength;
	const out = new Uint8Array(mp4.byteLength + ctts.byteLength);
	out.set(mp4.subarray(0, insertAt), 0);
	out.set(ctts, insertAt);
	out.set(mp4.subarray(insertAt), insertAt + ctts.byteLength);

	const view = new DataView(out.buffer);
	for (const ancestor of [moov, trak, mdia, minf, stbl]) {
		const headerPos = ancestor.body.byteOffset - 8;
		view.setUint32(headerPos, view.getUint32(headerPos) + ctts.byteLength);
	}
	const stcoBodyPos = stco.body.byteOffset;
	const chunkCount = view.getUint32(stcoBodyPos + 4);
	for (let i = 0; i < chunkCount; i++) {
		const pos = stcoBodyPos + 8 + i * 4;
		view.setUint32(pos, view.getUint32(pos) + ctts.byteLength);
	}
	return out;
}

test.skipIf(!Bun.which("ffmpeg") || !Bun.which("ffprobe"))(
	"header-first and moov probing matches full packet ffprobe across container and MP4 edge cases",
	async () => {
		const directory = mkdtempSync(join(tmpdir(), "cap-probe-equiv-"));
		const generate = async (name: string, args: string[]) => {
			const out = join(directory, name);
			const proc = Bun.spawn(["ffmpeg", "-v", "error", "-y", ...args, out], {
				stdout: "ignore",
				stderr: "pipe",
			});
			const stderr = await new Response(proc.stderr).text();
			const code = await proc.exited;
			expect(code, `${name}: ${stderr}`).toBe(0);
			return out;
		};
		let server: http.Server | null = null;
		try {
			const [faststartPath, , largeGopPath] = await Promise.all([
				generate("h264_faststart.mp4", [
					"-f",
					"lavfi",
					"-i",
					"color=c=blue:s=64x64:r=5",
					"-t",
					"5",
					"-pix_fmt",
					"yuv420p",
					"-c:v",
					"libx264",
					"-preset",
					"ultrafast",
					"-bf",
					"0",
					"-g",
					"10",
					"-movflags",
					"+faststart",
				]),
				generate("h264_moov_end.mp4", [
					"-f",
					"lavfi",
					"-i",
					"color=c=blue:s=64x64:r=5",
					"-t",
					"5",
					"-pix_fmt",
					"yuv420p",
					"-c:v",
					"libx264",
					"-preset",
					"ultrafast",
					"-bf",
					"0",
					"-g",
					"10",
				]),
				generate("h264_large_gop.mp4", [
					"-f",
					"lavfi",
					"-i",
					"color=c=blue:s=64x64:r=5",
					"-t",
					"6",
					"-pix_fmt",
					"yuv420p",
					"-c:v",
					"libx264",
					"-preset",
					"ultrafast",
					"-bf",
					"0",
					"-g",
					"60",
					"-keyint_min",
					"60",
					"-sc_threshold",
					"0",
					"-movflags",
					"+faststart",
				]),
				generate("h264_exact_4s.mp4", [
					"-f",
					"lavfi",
					"-i",
					"color=c=blue:s=64x64:r=5",
					"-t",
					"8",
					"-pix_fmt",
					"yuv420p",
					"-c:v",
					"libx264",
					"-preset",
					"ultrafast",
					"-bf",
					"0",
					"-g",
					"20",
					"-keyint_min",
					"20",
					"-sc_threshold",
					"0",
					"-movflags",
					"+faststart",
				]),
				generate("h264_bframes.mp4", [
					"-f",
					"lavfi",
					"-i",
					"color=c=blue:s=64x64:r=5",
					"-t",
					"2",
					"-pix_fmt",
					"yuv420p",
					"-c:v",
					"libx264",
					"-preset",
					"ultrafast",
					"-bf",
					"2",
					"-g",
					"10",
					"-movflags",
					"+faststart",
				]),
				generate("h264_fmp4.mp4", [
					"-f",
					"lavfi",
					"-i",
					"color=c=blue:s=64x64:r=5",
					"-t",
					"2",
					"-pix_fmt",
					"yuv420p",
					"-c:v",
					"libx264",
					"-preset",
					"ultrafast",
					"-bf",
					"0",
					"-g",
					"10",
					"-movflags",
					"frag_keyframe+empty_moov",
				]),
				generate("h264_elst_shift.mp4", [
					"-f",
					"lavfi",
					"-i",
					"color=c=blue:s=64x64:r=5",
					"-t",
					"8",
					"-vf",
					"setpts=PTS+5/TB",
					"-pix_fmt",
					"yuv420p",
					"-c:v",
					"libx264",
					"-preset",
					"ultrafast",
					"-bf",
					"0",
					"-g",
					"10",
					"-movflags",
					"+faststart",
				]),
				generate("h264_yuv444p.mp4", [
					"-f",
					"lavfi",
					"-i",
					"color=c=blue:s=64x64:r=5",
					"-t",
					"1",
					"-pix_fmt",
					"yuv444p",
					"-c:v",
					"libx264",
					"-preset",
					"ultrafast",
					"-bf",
					"0",
					"-g",
					"10",
					"-movflags",
					"+faststart",
				]),
				generate("vp9.webm", [
					"-f",
					"lavfi",
					"-i",
					"color=c=blue:s=64x64:r=5",
					"-t",
					"1",
					"-pix_fmt",
					"yuv420p",
					"-c:v",
					"libvpx-vp9",
					"-deadline",
					"realtime",
				]),
				generate("audio_only.mp4", [
					"-f",
					"lavfi",
					"-i",
					"sine=frequency=440:duration=1",
					"-c:a",
					"aac",
				]),
			]);

			const faststartBytes = new Uint8Array(readFileSync(faststartPath));
			writeFileSync(
				join(directory, "h264_ctts.mp4"),
				injectCttsIntoFaststartMp4(faststartBytes, 512),
			);
			writeFileSync(
				join(directory, "h264_truncated.mp4"),
				faststartBytes.subarray(0, faststartBytes.byteLength - 20),
			);
			writeFileSync(
				join(directory, "corrupt.mp4"),
				new Uint8Array(2048).fill(0xab),
			);

			const noStssLargeGop = new Uint8Array(readFileSync(largeGopPath));
			const moov = parseBoxes(noStssLargeGop).find((b) => b.type === "moov");
			const trak = moov && parseBoxes(moov.body).find((b) => b.type === "trak");
			const stbl =
				trak &&
				child(child(child(trak, "mdia") ?? trak, "minf") ?? trak, "stbl");
			const stss = stbl && child(stbl, "stss");
			if (!stss) throw new Error("missing stss");
			noStssLargeGop.set(
				new TextEncoder().encode("free"),
				stss.body.byteOffset - 4,
			);
			writeFileSync(
				join(directory, "h264_no_stss_large_gop.mp4"),
				noStssLargeGop,
			);

			server = http.createServer((req, res) => {
				const name = (req.url ?? "/").slice(1);
				const filePath = join(directory, name);
				const size = statSync(filePath).size;
				const range = req.headers.range?.match(/^bytes=(\d+)-(\d*)$/);
				let start = 0;
				let end = size - 1;
				let status = 200;
				const headers: Record<string, string | number> = {
					"accept-ranges": "bytes",
				};
				if (range) {
					start = Number(range[1]);
					end = range[2] ? Math.min(Number(range[2]), size - 1) : size - 1;
					status = 206;
					headers["content-range"] = `bytes ${start}-${end}/${size}`;
				}
				headers["content-length"] = end - start + 1;
				res.writeHead(status, headers);
				const stream = createReadStream(filePath, { start, end });
				stream.pipe(res);
				res.on("close", () => stream.destroy());
			});
			await new Promise<void>((resolve) =>
				server?.listen(0, "127.0.0.1", resolve),
			);
			const { port } = server.address() as { port: number };

			const cases: [string, "header" | "moov" | "packet"][] = [
				["h264_faststart.mp4", "moov"],
				["h264_moov_end.mp4", "moov"],
				["h264_large_gop.mp4", "moov"],
				["h264_exact_4s.mp4", "packet"],
				["h264_bframes.mp4", "header"],
				["h264_fmp4.mp4", "packet"],
				["h264_elst_shift.mp4", "packet"],
				["h264_ctts.mp4", "packet"],
				["h264_yuv444p.mp4", "header"],
				["vp9.webm", "header"],
				["audio_only.mp4", "header"],
				["h264_truncated.mp4", "packet"],
				["corrupt.mp4", "header"],
				["h264_no_stss_large_gop.mp4", "packet"],
			];

			await Promise.all(
				cases.map(async ([name, expectedPath]) => {
					const url = `http://127.0.0.1:${port}/${name}`;
					const baselineProc = Bun.spawn(["ffprobe", ...probeArgs(url)], {
						stdout: "pipe",
						stderr: "ignore",
					});
					const baselineOut = await new Response(baselineProc.stdout).text();
					const baselineExit = await baselineProc.exited;
					expect(sourceSizeError(baselineOut)).toBeNull();
					const baselineRemux = baselineExit === 0 && canRemux(baselineOut);

					const optimized = await decideRemux(url);
					expect(optimized.remux, name).toBe(baselineRemux);
					expect(optimized.path, name).toBe(expectedPath);
				}),
			);
		} finally {
			if (server) {
				server.closeAllConnections();
				await new Promise<void>((resolve) => server?.close(() => resolve()));
			}
			rmSync(directory, { recursive: true, force: true });
		}
	},
);
