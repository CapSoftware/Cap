import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import { parseHlsAttributes, selectHlsTracks } from "./streaming";

const LOOM_RESOURCE_PATH =
	/\/id\/([0-9a-f]{32})\/.*\/resource\/hls\/[^/]+\.m3u8$/;
const VIDEO_PLAYLIST = /^mediaplaylist-(video(?:-[a-z0-9]+)*)\.m3u8$/;
const SEGMENT_SECONDS = 4;
const MAX_SEGMENTS = 1 << 16;
const PAST_END_CHECKS = 8;
const PROBE_TIMEOUT_MS = 30_000;

export function isMissingHlsPlaylist(error: unknown): boolean {
	return (
		error instanceof Error &&
		error.message.startsWith("Failed to fetch HLS playlist: 404")
	);
}

async function segmentExists(
	fetchImpl: typeof fetch,
	url: string,
	signal: AbortSignal,
	timeoutMs: number,
): Promise<boolean> {
	const response = await fetchImpl(url, {
		headers: { Range: "bytes=0-0" },
		signal: AbortSignal.any([signal, AbortSignal.timeout(timeoutMs)]),
	});
	await response.body?.cancel();
	if (response.ok) return true;
	if (response.status === 404) return false;
	throw new Error(`Loom segment check failed: ${response.status}`);
}

const PROBE_CONCURRENCY = 16;
const ABSENT_TRACK_SAMPLES = 16;

async function anyExists(
	exists: (index: number) => Promise<boolean>,
	indexes: number[],
): Promise<boolean> {
	let next = 0;
	let found = false;
	let failed = false;
	await Promise.all(
		Array.from(
			{ length: Math.min(PROBE_CONCURRENCY, indexes.length) },
			async () => {
				while (!found && !failed && next < indexes.length) {
					const index = indexes[next++];
					try {
						if (index !== undefined && (await exists(index))) found = true;
					} catch (error) {
						failed = true;
						throw error;
					}
				}
			},
		),
	);
	return found;
}

function range(start: number, end: number): number[] {
	return Array.from({ length: Math.max(0, end - start) }, (_, i) => start + i);
}

export async function countSegments(
	exists: (index: number) => Promise<boolean>,
): Promise<number | null> {
	if (!(await exists(0))) return 0;
	let present = 0;
	let missing = 1;
	while (await exists(missing)) {
		present = missing;
		missing *= 2;
		if (missing > MAX_SEGMENTS) return null;
	}
	while (missing - present > 1) {
		const middle = Math.floor((present + missing) / 2);
		if (await exists(middle)) present = middle;
		else missing = middle;
	}
	const denseEnd = present + 1 + Math.max(PAST_END_CHECKS, present + 1);
	if (await anyExists(exists, range(present + 1, denseEnd))) return null;
	for (let index = denseEnd; index <= MAX_SEGMENTS; index *= 2)
		if (await exists(index)) return null;
	return present + 1;
}

export async function isTrackAbsent(
	exists: (index: number) => Promise<boolean>,
	segments: number,
): Promise<boolean> {
	const samples = new Set(
		Array.from({ length: ABSENT_TRACK_SAMPLES }, (_, i) =>
			Math.floor((i * segments) / ABSENT_TRACK_SAMPLES),
		),
	);
	samples.add(segments - 1);
	return !(await anyExists(exists, [...samples]));
}

function mediaPlaylist(segmentUrl: (index: number) => string, count: number) {
	const lines = [
		"#EXTM3U",
		"#EXT-X-VERSION:3",
		`#EXT-X-TARGETDURATION:${SEGMENT_SECONDS}`,
		"#EXT-X-MEDIA-SEQUENCE:0",
		"#EXT-X-PLAYLIST-TYPE:VOD",
	];
	for (let index = 0; index < count; index++)
		lines.push(`#EXTINF:${SEGMENT_SECONDS.toFixed(3)},`, segmentUrl(index));
	lines.push("#EXT-X-ENDLIST");
	return lines.join("\n");
}

export async function rebuildLoomHlsFromSegments(
	masterUrl: string,
	dirPath: string,
	fetchImpl: typeof fetch,
	signal: AbortSignal,
	timeoutMs = PROBE_TIMEOUT_MS,
): Promise<string | null> {
	try {
		return await rebuild(masterUrl, dirPath, fetchImpl, signal, timeoutMs);
	} catch (error) {
		if (signal.aborted) throw error;
		return null;
	}
}

async function rebuild(
	masterUrl: string,
	dirPath: string,
	fetchImpl: typeof fetch,
	signal: AbortSignal,
	timeoutMs: number,
): Promise<string | null> {
	const parsed = new URL(masterUrl);
	const loomId = LOOM_RESOURCE_PATH.exec(parsed.pathname)?.[1];
	if (!loomId) return null;
	const response = await fetchImpl(masterUrl, {
		signal: AbortSignal.any([signal, AbortSignal.timeout(timeoutMs)]),
	});
	if (!response.ok) {
		await response.body?.cancel();
		return null;
	}
	const selection = selectHlsTracks(await response.text());
	const variantLine = selection?.masterLines.find((line) =>
		line.startsWith("#EXT-X-STREAM-INF:"),
	);
	const videoName = selection
		? VIDEO_PLAYLIST.exec(selection.video.split("?")[0] ?? "")?.[1]
		: undefined;
	if (!selection || !variantLine || !videoName) return null;

	const baseUrl = new URL(".", parsed).toString();
	const segmentUrl = (name: string) => (index: number) =>
		`${baseUrl}${loomId}-${name}-${index}.ts${parsed.search}`;
	const probe = (name: string) => (index: number) =>
		segmentExists(fetchImpl, segmentUrl(name)(index), signal, timeoutMs);
	const [videoCount, audioCount] = await Promise.all([
		countSegments(probe(videoName)),
		countSegments(probe("audio")),
	]);
	if (!videoCount || audioCount === null) return null;
	if (audioCount === 0 && !(await isTrackAbsent(probe("audio"), videoCount)))
		return null;
	if (audioCount > 0 && Math.abs(audioCount - videoCount) > 1) return null;

	const videoPath = join(dirPath, "rebuilt-video.m3u8");
	await writeFile(videoPath, mediaPlaylist(segmentUrl(videoName), videoCount));
	const attributes = parseHlsAttributes(
		variantLine.slice(variantLine.indexOf(":") + 1),
	);
	const streamInf = [
		`BANDWIDTH=${attributes.BANDWIDTH ?? "1"}`,
		...(attributes.RESOLUTION ? [`RESOLUTION=${attributes.RESOLUTION}`] : []),
		...(audioCount > 0 ? ['AUDIO="audio"'] : []),
	];
	const master = ["#EXTM3U", "#EXT-X-VERSION:3"];
	if (audioCount > 0) {
		const audioPath = join(dirPath, "rebuilt-audio.m3u8");
		await writeFile(audioPath, mediaPlaylist(segmentUrl("audio"), audioCount));
		master.push(
			`#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="audio",NAME="audio",DEFAULT="YES",URI="${audioPath}"`,
		);
	}
	master.push(`#EXT-X-STREAM-INF:${streamInf.join(",")}`, videoPath);
	const masterPath = join(dirPath, "rebuilt-master.m3u8");
	await writeFile(masterPath, master.join("\n"));
	return masterPath;
}
