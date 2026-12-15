import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import { parseHlsAttributes, selectHlsTracks } from "./streaming";

const LOOM_RESOURCE_PATH =
	/\/id\/([0-9a-f]{32})\/.*\/resource\/hls\/[^/]+\.m3u8$/;
const VIDEO_PLAYLIST = /^mediaplaylist-(video(?:-[a-z0-9]+)*)\.m3u8$/;
const SEGMENT_SECONDS = 4;
const MAX_SEGMENTS = 1 << 16;
const PAST_END_CHECKS = 8;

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
): Promise<boolean> {
	const response = await fetchImpl(url, {
		headers: { Range: "bytes=0-0" },
		signal,
	});
	await response.body?.cancel();
	if (response.ok) return true;
	if (response.status === 404) return false;
	throw new Error(`Loom segment check failed: ${response.status}`);
}

async function countSegments(
	exists: (index: number) => Promise<boolean>,
): Promise<number> {
	if (!(await exists(0))) return 0;
	let present = 0;
	let missing = 1;
	while (await exists(missing)) {
		present = missing;
		missing *= 2;
		if (missing > MAX_SEGMENTS) return 0;
	}
	while (missing - present > 1) {
		const middle = Math.floor((present + missing) / 2);
		if (await exists(middle)) present = middle;
		else missing = middle;
	}
	for (let offset = 1; offset <= PAST_END_CHECKS; offset++)
		if (await exists(present + offset)) return 0;
	return present + 1;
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
): Promise<string | null> {
	const parsed = new URL(masterUrl);
	const loomId = LOOM_RESOURCE_PATH.exec(parsed.pathname)?.[1];
	if (!loomId) return null;
	const response = await fetchImpl(masterUrl, { signal });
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
	const counter = (name: string) =>
		countSegments((index) =>
			segmentExists(fetchImpl, segmentUrl(name)(index), signal),
		);
	const [videoCount, audioCount] = await Promise.all([
		counter(videoName),
		counter("audio"),
	]);
	if (videoCount === 0) return null;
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
