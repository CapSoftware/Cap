import { pipeline, type Readable } from "node:stream";
import { StringDecoder } from "node:string_decoder";
import { createGunzip } from "node:zlib";
import type { DeveloperVideoResolutionTier } from "@cap/database/types";
import { planDeveloperVideoEncode } from "./developer-video-plan";

export const DELIVERY_RENDITION_TIERS = [
	"360p",
	"720p",
	"1080p",
	"1440p",
	"2160p",
] as const;

export type DeliveryRenditionTier = (typeof DELIVERY_RENDITION_TIERS)[number];
export type DeliveryTier = DeliveryRenditionTier | "audio";
export type DeliveryKind = DeliveryTier | "mp4";

export interface DeliveryRequest {
	day: string;
	appId: string;
	videoId: string;
	kind: DeliveryKind;
	key: string;
	rangeStart: number;
	bytes: number;
	bodyBytes: number;
	abandoned: boolean;
}

export type DeliveryPart = [
	day: string,
	appId: string,
	videoId: string,
	tier: DeliveryTier,
	requests: number,
	bytes: number,
	milliseconds: number,
	abandonedBytes: number,
];

const ID = "[A-Za-z0-9_-]{1,64}";
const DELIVERY_PATH = new RegExp(
	`^/(developer/(${ID})/(${ID})/${ID}/${ID}/(?:hls/(360p|720p|1080p|1440p|2160p|audio)(?:-\\d+-${ID})?\\.m4s|(video)\\.mp4))$`,
);
// A ladder encoded in slices stores each slice's media as
// <rendition>-<slice>-<attempt>.m4s next to the whole ladder's playlists.
const SLICE_MEDIA_FILE = /^([A-Za-z0-9]+)-\d+-[A-Za-z0-9_-]+\.m4s$/;
const DAY = /^\d{4}-\d{2}-\d{2}$/;
const DELIVERED_STATUSES = new Set(["200", "206"]);
const TIERS = new Set<string>(DELIVERY_RENDITION_TIERS);

function field(record: Record<string, unknown>, name: string): string | null {
	const value = record[name];
	if (typeof value === "string") return value;
	if (typeof value === "number") return String(value);
	return null;
}

function count(value: string | null): number | null {
	if (value === null || !/^\d{1,15}$/.test(value)) return null;
	return Number(value);
}

export function parseDeliveryRecord(
	record: Record<string, unknown>,
): DeliveryRequest | null {
	const status = field(record, "sc-status");
	if (!status || !DELIVERED_STATUSES.has(status)) return null;
	if (field(record, "cs-method") !== "GET") return null;
	const day = field(record, "date");
	if (!day || !DAY.test(day)) return null;
	const path = field(record, "cs-uri-stem");
	const match = path ? DELIVERY_PATH.exec(path) : null;
	if (!match) return null;
	const [, key, appId, videoId, tier, mp4] = match;
	if (!key || !appId || !videoId) return null;
	const bytes = count(field(record, "sc-bytes"));
	if (!bytes) return null;
	const contentLength = count(field(record, "sc-content-len"));
	const rangeStart = count(field(record, "sc-range-start"));
	const rangeEnd = count(field(record, "sc-range-end"));
	const rangeLength =
		rangeStart !== null && rangeEnd !== null && rangeEnd >= rangeStart
			? rangeEnd - rangeStart + 1
			: null;
	// CloudFront marks a transfer "Error" when the connection ends early, which
	// also happens after the whole body was sent (a client that closes as soon
	// as it has read the range). Only a body shorter than expected is abandoned.
	// sc-bytes includes the response headers, so a body short by less than the
	// header size still reads as complete; that difference is negligible. With
	// no known length the line stays abandoned, the conservative side. The
	// expected body never exceeds the content length, so a range that runs past
	// the end of the object cannot make a complete transfer look short.
	const expectedBody =
		rangeLength !== null && contentLength !== null
			? Math.min(rangeLength, contentLength)
			: (rangeLength ?? contentLength);
	const abandoned =
		field(record, "x-edge-result-type") === "Error" &&
		(expectedBody === null || bytes < expectedBody);
	return {
		day,
		appId,
		videoId,
		kind: mp4 ? "mp4" : (tier as DeliveryTier),
		key,
		rangeStart: rangeStart ?? 0,
		bytes,
		abandoned,
		bodyBytes: Math.min(
			bytes,
			contentLength ?? Number.POSITIVE_INFINITY,
			rangeLength ?? Number.POSITIVE_INFINITY,
		),
	};
}

export function parseDeliveryLine(line: string): DeliveryRequest | null {
	if (!line.includes("/developer/")) return null;
	let record: unknown;
	try {
		record = JSON.parse(line);
	} catch {
		return null;
	}
	if (!record || typeof record !== "object" || Array.isArray(record)) {
		return null;
	}
	return parseDeliveryRecord(record as Record<string, unknown>);
}

export interface HlsSegment {
	start: number;
	end: number;
	duration: number;
}

export function parseHlsByteRanges(
	playlist: string,
	mediaName: string,
): HlsSegment[] | null {
	const segments: HlsSegment[] = [];
	// A ladder joined from slices lists one media file per slice. A range with
	// no offset continues from the previous segment of the same file.
	const nextOffsets = new Map<string, number>();
	let duration: number | null = null;
	let range: { start: number | null; length: number } | null = null;
	for (const raw of playlist.split(/\r?\n/)) {
		const line = raw.trim();
		if (line.length === 0) continue;
		const extinf = /^#EXTINF:([0-9.]+)/.exec(line);
		if (extinf) {
			duration = Number(extinf[1]);
			continue;
		}
		const byterange = /^#EXT-X-BYTERANGE:(\d+)(?:@(\d+))?$/.exec(line);
		if (byterange) {
			range = {
				start: byterange[2] === undefined ? null : Number(byterange[2]),
				length: Number(byterange[1]),
			};
			continue;
		}
		if (line.startsWith("#")) continue;
		if (range === null || duration === null || !Number.isFinite(duration)) {
			return null;
		}
		const start = range.start ?? nextOffsets.get(line) ?? 0;
		nextOffsets.set(line, start + range.length);
		if (line === mediaName) {
			segments.push({ start, end: start + range.length, duration });
		} else if (!SLICE_MEDIA_FILE.test(line)) {
			return null;
		}
		range = null;
		duration = null;
	}
	if (segments.length === 0) return null;
	return segments.sort((a, b) => a.start - b.start);
}

export function hlsSecondsDelivered(
	segments: HlsSegment[],
	start: number,
	length: number,
): number {
	const end = start + length;
	let low = 0;
	let high = segments.length;
	while (low < high) {
		const mid = (low + high) >> 1;
		if ((segments[mid]?.end ?? 0) <= start) low = mid + 1;
		else high = mid;
	}
	let seconds = 0;
	for (let i = low; i < segments.length; i++) {
		const segment = segments[i];
		if (!segment || segment.start >= end) break;
		const overlap = Math.min(end, segment.end) - Math.max(start, segment.start);
		if (overlap > 0) {
			seconds += (segment.duration * overlap) / (segment.end - segment.start);
		}
	}
	return seconds;
}

export interface DeliveryVideo {
	appId: string;
	duration: number | null;
	width: number | null;
	height: number | null;
	maxResolutionTier: DeveloperVideoResolutionTier;
	renditions: { name: string; width: number; height: number; bytes: number }[];
	mp4Bytes: number | null;
	test?: boolean;
}

export function readDeliveryVideo(row: {
	appId: string;
	test?: boolean;
	duration: number | null;
	width: number | null;
	height: number | null;
	maxResolutionTier: DeveloperVideoResolutionTier;
	renditions: unknown;
	processing: unknown;
}): DeliveryVideo {
	const renditions = (
		Array.isArray(row.renditions) ? row.renditions : []
	).flatMap((rendition: unknown) => {
		if (!rendition || typeof rendition !== "object") return [];
		const { name, width, height, bytes } = rendition as Record<string, unknown>;
		return typeof name === "string" &&
			TIERS.has(name) &&
			typeof width === "number" &&
			typeof height === "number"
			? [{ name, width, height, bytes: typeof bytes === "number" ? bytes : 0 }]
			: [];
	});
	const mp4Bytes =
		row.processing && typeof row.processing === "object"
			? (row.processing as { bytes?: { mp4?: unknown } }).bytes?.mp4
			: null;
	return {
		appId: row.appId,
		duration: row.duration,
		width: row.width,
		height: row.height,
		maxResolutionTier: row.maxResolutionTier,
		renditions,
		mp4Bytes: typeof mp4Bytes === "number" ? mp4Bytes : null,
		...(row.test ? { test: true } : {}),
	};
}

function bytesPerSecond(
	bytes: number | null | undefined,
	duration: number | null,
) {
	return bytes && bytes > 0 && duration && duration > 0
		? bytes / duration
		: null;
}

export function deliveryMp4Tier(
	video: DeliveryVideo,
): DeliveryRenditionTier | null {
	let tier: DeliveryRenditionTier | null = null;
	let pixels = 0;
	for (const rendition of video.renditions) {
		if (rendition.width * rendition.height > pixels) {
			pixels = rendition.width * rendition.height;
			tier = rendition.name as DeliveryRenditionTier;
		}
	}
	if (tier) return tier;
	if (!video.width || !video.height) return null;
	try {
		const { ladderMaxTier } = planDeveloperVideoEncode(
			{ width: video.width, height: video.height },
			video.maxResolutionTier,
		);
		return ladderTopTier(video.width, video.height, ladderMaxTier);
	} catch {
		return null;
	}
}

const LADDER = [
	{ name: "2160p", shortSide: 2160 },
	{ name: "1440p", shortSide: 1440 },
	{ name: "1080p", shortSide: 1080 },
	{ name: "720p", shortSide: 720 },
	{ name: "360p", shortSide: 360 },
] as const;
const MAX_ENCODE_DIMENSION = 4096;
const WIDESCREEN = 16 / 9;

// Mirrors the top rung name of planHlsLadder in apps/media-server/src/lib/
// hls-ladder.ts, which names renditions by their encoded size. The MP4 is
// encoded at that top rung's size, so a video whose HLS failed still gets the
// label its top rendition would have had.
export function ladderTopTier(
	width: number,
	height: number,
	maxTier: DeliveryRenditionTier,
): DeliveryRenditionTier {
	const maxIndex = Math.max(
		0,
		LADDER.findIndex((tier) => tier.name === maxTier),
	);
	const sourceShort = Math.min(width, height);
	const sourceLong = Math.max(width, height);
	const topShort = Math.min(sourceShort, LADDER[maxIndex]?.shortSide ?? 2160);
	const scale = Math.min(
		1,
		topShort / sourceShort,
		MAX_ENCODE_DIMENSION / sourceLong,
	);
	const even = (value: number) => Math.max(2, Math.round(value / 2) * 2);
	const pixels = even(width * scale) * even(height * scale);
	let byShort = LADDER.length - 1;
	let byPixels = LADDER.length - 1;
	for (let index = LADDER.length - 2; index >= 0; index--) {
		const upper = LADDER[index];
		const lower = LADDER[index + 1];
		if (!upper || !lower) continue;
		if (topShort >= Math.sqrt(upper.shortSide * lower.shortSide))
			byShort = index;
		if (pixels >= WIDESCREEN * upper.shortSide * lower.shortSide) {
			byPixels = index;
		}
	}
	const top = LADDER[Math.max(maxIndex, Math.min(byShort, byPixels))];
	return top?.name ?? "360p";
}

export interface DeliveryResolver {
	// The segments `mediaName` holds in the playlist at `playlistKey`. Without
	// a name, the media file named like the playlist.
	hls(playlistKey: string, mediaName?: string): Promise<HlsSegment[] | null>;
	video(request: {
		videoId: string;
		key: string;
	}): Promise<DeliveryVideo | null>;
}

export function cachedDeliveryResolver(
	resolver: DeliveryResolver,
): DeliveryResolver {
	const playlists = new Map<string, Promise<HlsSegment[] | null>>();
	const videos = new Map<string, Promise<DeliveryVideo | null>>();
	const remember = <T>(
		cache: Map<string, Promise<T>>,
		key: string,
		load: () => Promise<T>,
	) => {
		let entry = cache.get(key);
		if (!entry) {
			entry = load();
			cache.set(key, entry);
			entry.catch(() => cache.delete(key));
		}
		return entry;
	};
	return {
		hls: (key, mediaName) =>
			remember(playlists, `${key}\n${mediaName ?? ""}`, () =>
				resolver.hls(key, mediaName),
			),
		video: (request) =>
			remember(videos, request.videoId, () => resolver.video(request)),
	};
}

export type DeliveryMethod =
	| "playlist"
	| "rendition-estimate"
	| "mp4-estimate"
	| "audio"
	| "no-rate";

export interface DeliveredSeconds {
	tier: DeliveryTier;
	seconds: number;
	method: DeliveryMethod;
}

async function ownedVideo(
	request: DeliveryRequest,
	resolver: DeliveryResolver,
) {
	const video = await resolver.video(request);
	return video && video.appId === request.appId ? video : null;
}

// A slice's media is listed in the whole ladder's playlist once every slice is
// in. Before that, only the slice's own playlist in the encode's slices folder
// lists it, under the name the encoder gave it.
async function hlsSegments(
	request: DeliveryRequest,
	resolver: DeliveryResolver,
): Promise<HlsSegment[] | null> {
	const folder = request.key.slice(0, request.key.lastIndexOf("/") + 1);
	const file = request.key.slice(folder.length);
	const slice = SLICE_MEDIA_FILE.exec(file);
	if (!slice) return resolver.hls(request.key.replace(/\.m4s$/, ".m3u8"));
	const [, rendition] = slice;
	return (
		(await resolver.hls(`${folder}${rendition}.m3u8`, file)) ??
		(await resolver.hls(
			`${folder.replace(/hls\/$/, "slices/")}${file.replace(/\.m4s$/, ".m3u8")}`,
			`${rendition}.m4s`,
		))
	);
}

/**
 * Measurement only. HLS seconds are exact: a byte range maps to the playlist's
 * segments, and a range that covers part of a segment counts it pro rata by
 * bytes. Without a playlist (the video was purged), and for MP4 downloads,
 * seconds are estimated from the file's average bytes per second on the video
 * row. Audio has no seconds. Transfers the viewer abandons part-way aren't
 * counted: they are recorded as abandonedBytes only.
 */
export async function deliveredSeconds(
	request: DeliveryRequest,
	resolver: DeliveryResolver,
): Promise<DeliveredSeconds | null> {
	if (request.kind === "audio") {
		return { tier: "audio", seconds: 0, method: "audio" };
	}
	if (request.kind === "mp4") {
		const video = await ownedVideo(request, resolver);
		const tier = video ? deliveryMp4Tier(video) : null;
		if (!video || !tier) return null;
		const rate = bytesPerSecond(video.mp4Bytes, video.duration);
		return rate
			? { tier, seconds: request.bodyBytes / rate, method: "mp4-estimate" }
			: { tier, seconds: 0, method: "no-rate" };
	}
	const segments = await hlsSegments(request, resolver);
	if (segments) {
		return {
			tier: request.kind,
			seconds: hlsSecondsDelivered(
				segments,
				request.rangeStart,
				request.bodyBytes,
			),
			method: "playlist",
		};
	}
	const video = await ownedVideo(request, resolver);
	const rendition = video?.renditions.find((r) => r.name === request.kind);
	const rate = bytesPerSecond(rendition?.bytes, video?.duration ?? null);
	return rate
		? {
				tier: request.kind,
				seconds: request.bodyBytes / rate,
				method: "rendition-estimate",
			}
		: { tier: request.kind, seconds: 0, method: "no-rate" };
}

async function abandonedTier(
	request: DeliveryRequest,
	resolver: DeliveryResolver,
): Promise<DeliveryTier | null> {
	if (request.kind !== "mp4") return request.kind;
	const video = await ownedVideo(request, resolver);
	return video ? deliveryMp4Tier(video) : null;
}

export interface DeliveryMethodTotals {
	seconds: Record<DeliveryMethod, number>;
	requests: Record<DeliveryMethod, number>;
	unlabelled: number;
}

export function emptyMethodTotals(): DeliveryMethodTotals {
	const zero = () => ({
		playlist: 0,
		"rendition-estimate": 0,
		"mp4-estimate": 0,
		audio: 0,
		"no-rate": 0,
	});
	return { seconds: zero(), requests: zero(), unlabelled: 0 };
}

export function addMethodTotals(
	into: DeliveryMethodTotals,
	from: DeliveryMethodTotals,
) {
	for (const method of Object.keys(from.seconds) as DeliveryMethod[]) {
		into.seconds[method] += from.seconds[method];
		into.requests[method] += from.requests[method];
	}
	into.unlabelled += from.unlabelled;
}

export class DeliveryTally {
	private readonly parts = new Map<string, DeliveryPart>();

	private part(request: DeliveryRequest, tier: DeliveryTier) {
		const key = `${request.day}\0${request.appId}\0${request.videoId}\0${tier}`;
		let part = this.parts.get(key);
		if (!part) {
			part = [request.day, request.appId, request.videoId, tier, 0, 0, 0, 0];
			this.parts.set(key, part);
		}
		return part;
	}

	add(request: DeliveryRequest, delivered: DeliveredSeconds) {
		const part = this.part(request, delivered.tier);
		part[4] += 1;
		part[5] += request.bytes;
		part[6] += delivered.seconds * 1000;
	}

	abandon(request: DeliveryRequest, tier: DeliveryTier) {
		this.part(request, tier)[7] += request.bytes;
	}

	toParts(): DeliveryPart[] {
		return [...this.parts.values()].map((part) => {
			const rounded = [...part] as DeliveryPart;
			rounded[6] = Math.round(part[6]);
			return rounded;
		});
	}
}

export interface MeteredLogFile {
	parts: DeliveryPart[];
	lines: number;
	delivered: number;
	methods: DeliveryMethodTotals;
}

export async function meterDeliveryLog(
	gzipped: Readable,
	resolver: DeliveryResolver,
): Promise<MeteredLogFile> {
	const tally = new DeliveryTally();
	const methods = emptyMethodTotals();
	let lines = 0;
	let delivered = 0;
	const take = async (line: string) => {
		if (line.length === 0) return;
		lines += 1;
		const request = parseDeliveryLine(line);
		if (!request) return;
		// Test videos are free to watch, so their requests are never metered.
		if ((await resolver.video(request))?.test) return;
		if (request.abandoned) {
			const tier = await abandonedTier(request, resolver);
			if (tier) tally.abandon(request, tier);
			else methods.unlabelled += 1;
			return;
		}
		const seconds = await deliveredSeconds(request, resolver);
		if (!seconds) {
			methods.unlabelled += 1;
			return;
		}
		delivered += 1;
		methods.seconds[seconds.method] += seconds.seconds;
		methods.requests[seconds.method] += 1;
		tally.add(request, seconds);
	};
	const unzipped = pipeline(gzipped, createGunzip(), () => {});
	const decoder = new StringDecoder("utf8");
	let pending = "";
	for await (const chunk of unzipped) {
		pending += decoder.write(chunk as Buffer);
		let start = 0;
		for (;;) {
			const end = pending.indexOf("\n", start);
			if (end === -1) break;
			await take(pending.slice(start, end).trim());
			start = end + 1;
		}
		pending = pending.slice(start);
	}
	pending += decoder.end();
	await take(pending.trim());
	return { parts: tally.toParts(), lines, delivered, methods };
}

const PART_TIERS = new Set<string>([...DELIVERY_RENDITION_TIERS, "audio"]);

function isCount(value: unknown): value is number {
	return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

export function readDeliveryParts(value: unknown): DeliveryPart[] {
	if (!Array.isArray(value)) return [];
	return value.flatMap((raw: unknown) => {
		if (!Array.isArray(raw) || (raw.length !== 7 && raw.length !== 8)) {
			return [];
		}
		const part = raw.length === 7 ? [...raw, 0] : raw;
		return typeof part[0] === "string" &&
			DAY.test(part[0]) &&
			typeof part[1] === "string" &&
			typeof part[2] === "string" &&
			typeof part[3] === "string" &&
			PART_TIERS.has(part[3]) &&
			isCount(part[4]) &&
			isCount(part[5]) &&
			isCount(part[6]) &&
			isCount(part[7])
			? [part as DeliveryPart]
			: [];
	});
}
