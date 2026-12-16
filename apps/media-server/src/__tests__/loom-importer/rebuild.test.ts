import { describe, expect, test } from "bun:test";
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
	countSegments,
	isTrackAbsent,
	rebuildLoomHlsFromSegments,
} from "../../loom-importer/rebuild";

const stored = (...ranges: Array<[number, number]>) => {
	const probed: number[] = [];
	const exists = async (index: number) => {
		probed.push(index);
		return ranges.some(([start, end]) => index >= start && index <= end);
	};
	return { exists, probed };
};

describe("countSegments", () => {
	test("counts a contiguous run", async () => {
		expect(await countSegments(stored([0, 1878]).exists)).toBe(1879);
		expect(await countSegments(stored([0, 0]).exists)).toBe(1);
	});

	test("reports a track with no first segment as absent", async () => {
		expect(await countSegments(stored().exists)).toBe(0);
	});

	test("rejects a gap that looks like the end of the recording", async () => {
		expect(await countSegments(stored([0, 7], [16, 99]).exists)).toBeNull();
		expect(await countSegments(stored([0, 7], [16, 20]).exists)).toBeNull();
		expect(await countSegments(stored([0, 1], [3, 3]).exists)).toBeNull();
	});

	test("rejects a long run that resumes after a gap", async () => {
		expect(await countSegments(stored([0, 99], [300, 1878]).exists)).toBeNull();
	});
});

describe("isTrackAbsent", () => {
	test("accepts a track with no segments", async () => {
		expect(await isTrackAbsent(stored().exists, 1879)).toBe(true);
	});

	test("rejects a track whose first segment alone is missing", async () => {
		expect(await isTrackAbsent(stored([1, 1878]).exists, 1879)).toBe(false);
	});
});

describe("rebuildLoomHlsFromSegments", () => {
	const master = `https://cdn.example/id/${"a".repeat(32)}/rev/${"b".repeat(32)}/resource/hls/playlist.m3u8?Signature=s`;
	const masterBody = [
		"#EXTM3U",
		"#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1920x1080",
		"mediaplaylist-video-bitrate4000.m3u8",
	].join("\n");
	const fetchWith = (segmentStatus: number) =>
		(async (input: RequestInfo | URL) =>
			String(input).includes("playlist.m3u8")
				? new Response(masterBody)
				: new Response(null, { status: segmentStatus })) as typeof fetch;

	test("gives up instead of failing when Loom answers probes with errors", async () => {
		const dir = await mkdtemp(join(tmpdir(), "rebuild-test-"));
		expect(
			await rebuildLoomHlsFromSegments(
				master,
				dir,
				fetchWith(500),
				new AbortController().signal,
			),
		).toBeNull();
	});

	test("gives up when a Loom probe hangs", async () => {
		const dir = await mkdtemp(join(tmpdir(), "rebuild-test-"));
		const hanging = (async (input: RequestInfo | URL, init?: RequestInit) => {
			if (String(input).includes("playlist.m3u8"))
				return new Response(masterBody);
			return new Promise<Response>((_, reject) =>
				init?.signal?.addEventListener("abort", () =>
					reject(init.signal?.reason),
				),
			);
		}) as typeof fetch;
		expect(
			await rebuildLoomHlsFromSegments(
				master,
				dir,
				hanging,
				new AbortController().signal,
				50,
			),
		).toBeNull();
	});

	test("still stops when the import is cancelled", async () => {
		const dir = await mkdtemp(join(tmpdir(), "rebuild-test-"));
		const controller = new AbortController();
		const aborting = (async () => {
			controller.abort(new Error("cancelled"));
			throw new Error("cancelled");
		}) as unknown as typeof fetch;
		await expect(
			rebuildLoomHlsFromSegments(master, dir, aborting, controller.signal),
		).rejects.toThrow("cancelled");
	});
});
