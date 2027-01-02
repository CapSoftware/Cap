import {
	afterAll,
	afterEach,
	beforeAll,
	describe,
	expect,
	test,
} from "bun:test";
import { execFileSync } from "node:child_process";
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import { probeOutput } from "../../loom-importer/media";

const fixturesDir = resolve(import.meta.dir, "../fixtures");

async function readInvocations(logPath: string): Promise<string[][]> {
	const text = await readFile(logPath, "utf8").catch(() => "");
	return text
		.split("\n")
		.filter((line) => line.length > 0)
		.map((line) => line.split("\t"));
}

describe("probeOutput", () => {
	let workDir: string;
	let webmPath: string;
	let highFpsPath: string;
	let binDir: string;
	let logPath: string;
	const originalPath = process.env.PATH ?? "";
	const realFfprobe = Bun.which("ffprobe");

	beforeAll(async () => {
		workDir = await mkdtemp(join(tmpdir(), "cap-probe-output-"));
		webmPath = join(workDir, "sample.webm");
		highFpsPath = join(workDir, "high-fps.mp4");
		execFileSync("ffmpeg", [
			"-hide_banner",
			"-loglevel",
			"error",
			"-y",
			"-f",
			"lavfi",
			"-i",
			"testsrc2=size=64x64:rate=15:duration=1",
			"-c:v",
			"libvpx-vp9",
			"-deadline",
			"realtime",
			"-cpu-used",
			"8",
			"-f",
			"webm",
			webmPath,
		]);
		execFileSync("ffmpeg", [
			"-hide_banner",
			"-loglevel",
			"error",
			"-y",
			"-f",
			"lavfi",
			"-i",
			"testsrc2=size=64x64:rate=300:duration=0.1",
			"-c:v",
			"libx264",
			"-preset",
			"ultrafast",
			"-movflags",
			"+faststart",
			highFpsPath,
		]);
		if (process.platform !== "win32" && realFfprobe) {
			binDir = await mkdtemp(join(workDir, "bin-"));
			logPath = join(workDir, "ffprobe.log");
			const wrapper = join(binDir, "ffprobe");
			const script = [
				"#!/bin/sh",
				"first=1",
				'for arg in "$@"; do',
				'  if [ "$first" -eq 1 ]; then',
				`    printf '%s' "$arg" >> "${logPath}"`,
				"    first=0",
				"  else",
				`    printf '\\t%s' "$arg" >> "${logPath}"`,
				"  fi",
				"done",
				`printf '\\n' >> "${logPath}"`,
				`exec "${realFfprobe}" "$@"`,
			].join("\n");
			await writeFile(wrapper, script, { mode: 0o755 });
			await chmod(wrapper, 0o755);
		}
	});

	afterEach(async () => {
		process.env.PATH = originalPath;
		if (logPath) {
			await rm(logPath, { force: true });
		}
	});

	afterAll(async () => {
		process.env.PATH = originalPath;
		await rm(workDir, { recursive: true, force: true });
	});

	function recordFfprobe() {
		if (process.platform !== "win32" && binDir) {
			process.env.PATH = `${binDir}${delimiter}${originalPath}`;
		}
	}

	test("skips -count_packets when an MP4 exposes a plausible nb_frames", async () => {
		recordFfprobe();
		const metadata = await probeOutput(
			join(fixturesDir, "test-with-audio.mp4"),
			new AbortController().signal,
		);
		expect(metadata.fps).toBe(25);
		expect(metadata.videoCodec).toBe("h264");
		if (process.platform !== "win32" && logPath) {
			const calls = await readInvocations(logPath);
			expect(calls).toHaveLength(1);
			expect(calls[0]).not.toContain("-count_packets");
		}
	});

	test("falls back to video-only -count_packets for fragmented MP4 without nb_frames", async () => {
		recordFfprobe();
		const metadata = await probeOutput(
			join(fixturesDir, "test-bframes-64-fragmented.mp4"),
			new AbortController().signal,
		);
		expect(metadata.fps).toBe(10);
		if (process.platform !== "win32" && logPath) {
			const calls = await readInvocations(logPath);
			expect(calls).toHaveLength(2);
			expect(calls[0]).not.toContain("-count_packets");
			expect(calls[1]).toContain("-count_packets");
			expect(calls[1]).toContain("-select_streams");
			expect(calls[1]).toContain("v:0");
		}
	});

	test("falls back to video-only -count_packets for WebM without nb_frames", async () => {
		recordFfprobe();
		const metadata = await probeOutput(webmPath, new AbortController().signal);
		expect(metadata.fps).toBe(15);
		expect(metadata.videoCodec).toBe("vp9");
		if (process.platform !== "win32" && logPath) {
			const calls = await readInvocations(logPath);
			expect(calls).toHaveLength(2);
			expect(calls[0]).not.toContain("-count_packets");
			expect(calls[1]).toContain("-count_packets");
			expect(calls[1]).toContain("v:0");
		}
	});

	test("falls back to video-only -count_packets when nb_frames implies an implausible frame rate", async () => {
		recordFfprobe();
		await expect(
			probeOutput(highFpsPath, new AbortController().signal),
		).rejects.toThrow("Imported Loom video has no readable frame rate");
		if (process.platform !== "win32" && logPath) {
			const calls = await readInvocations(logPath);
			expect(calls).toHaveLength(2);
			expect(calls[0]).not.toContain("-count_packets");
			expect(calls[1]).toContain("-count_packets");
			expect(calls[1]).toContain("v:0");
		}
	});
});
