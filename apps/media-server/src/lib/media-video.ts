import { createHash, randomUUID } from "node:crypto";
import { mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { isAbsolute, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { type BunFile, file } from "bun";
import {
	type CapcodecOptions,
	capcodecOptionsForJob,
	encodeVideoWithCapcodec,
	remainingTimeoutMs,
} from "./capcodec-encoder";
import { uploadDriveResumable } from "./drive-resumable-upload";
import { type EncodeStallWindows, watchEncodeProgress } from "./encode-stall";
import { collectFfmpegErrorLine, FfmpegExitError } from "./ffmpeg-errors";
import {
	type HdrColor,
	type HdrTransfer,
	hdrToSdrFilter,
	hdrTransferFrom,
	SDR_COLOR_ARGS,
} from "./hdr";
import { holdsHiddenMedia } from "./hidden-media";
import { HLS_LADDER_COPIED_AUDIO_MAX_KBPS } from "./hls-ladder";
import type { VideoMetadata } from "./job-manager";
import { fetchGuardedMedia, MediaAddressError } from "./media-address-guard";
import {
	capOutputSeconds,
	createGuardedMediaFetch,
	DOWNLOAD_TIMEOUT_MS,
	decodeThreadsFromEnv,
	encodeLengthLimit,
	normalizeLocalPath,
	outputLengthCapArgs,
	PROCESS_TIMEOUT_MS,
	type ProgressCallback,
	UPLOAD_TIMEOUT_MS,
	withTimeout,
} from "./media-common";
import {
	assertMediaFileContent,
	assertTrustedStreamingUrl,
	isMediaFileExtension,
	trustLocalPlaylist,
} from "./media-input-policy";
import { probeVideoFile } from "./media-probe";
import { spawn } from "./media-spawn";
import { fetchMedia, materializeMedia } from "./media-transfer";
import {
	buildGpuDecodeInputArgs,
	buildNvencEncodeArgs,
	canDecodeOnGpu,
	fitWithinEven,
	GPU_DECODE_FORMAT_FILTER,
	logNvencFallback,
	type NvencOptions,
	nvencFallbackReason,
	nvencOptionsFromEnv,
	recordNvencAttempt,
	selectedVideoEncoder,
} from "./nvenc-encoder";
import {
	DownloadTooLargeError,
	downloadUrlToPathParallel,
	parallelDownloadOptionsFromEnv,
} from "./parallel-download";
import { readRecordingAudioTail } from "./recording-packet-proof";
import {
	RecordingTimingError,
	readRecordingVideoTiming,
} from "./recording-timing";
import { registerSubprocess, terminateProcess } from "./subprocess";
import {
	createTempFile,
	ensureTempDir,
	getTempDir,
	type TempFileHandle,
} from "./temp-files";

const PROCESS_TIMEOUT_PER_SECOND_MS = 20_000;
const MAX_PROCESS_TIMEOUT_MS = 2 * 60 * 60 * 1000;
const SHORT_CLIP_START_ALLOWANCE_MS = 10 * 60 * 1000;
const SHORT_CLIP_FRAMES_PER_SECOND = 60;
const SHORT_CLIP_MS_PER_MEGAPIXEL_FRAME = 500;
// HLS/DASH sources are pulled as many sequential segment requests rather than
// one streamed fetch, so per-request overhead scales with video length. A
// flat 10-minute budget is enough for typical short recordings but not for a
// long (e.g. 60+ minute) manifest with 1000+ segments.
const STREAMING_DOWNLOAD_TIMEOUT_PER_SECOND_MS = 5_000;
const MAX_DOWNLOAD_TIMEOUT_MS = 30 * 60 * 1000;
const THUMBNAIL_TIMEOUT_MS = 60_000;
const PREVIEW_GIF_TIMEOUT_MS = 30_000;
const PROBE_H264_LEVEL_TIMEOUT_MS = 10_000;
const FFMPEG_HLS_CAPABILITY_TIMEOUT_MS = 10_000;
const UPLOAD_MAX_RETRIES = 4;
const UPLOAD_RETRY_BASE_MS = 250;
const MAX_STDERR_BYTES = 64 * 1024;
const REPAIR_TIMEOUT_MS = 5 * 60 * 1000;
const MAX_LEVEL_4_2_WIDTH = 2048;
const MAX_LEVEL_4_2_HEIGHT = 1088;
const MAX_LEVEL_5_1_WIDTH = 4096;
const MAX_LEVEL_5_1_HEIGHT = 2304;
const MULTIPART_MIN_PART_SIZE_BYTES = 5 * 1024 * 1024;
const MULTIPART_MAX_PARTS = 10_000;
const MULTIPART_ABORT_TIMEOUT_MS = 30_000;
const STORAGE_ERROR_BODY_LIMIT_BYTES = 2_048;
const MAX_DASH_SEGMENTS = 200_000;
export const LOOM_IMPORT_MAX_BYTES = 10 * 1024 ** 3;
// Four hours, the longest source the web app accepts, at 70 Mbit/s. Without a
// cap a source is bounded only by the download clock, on a disk every job shares.
export const MAX_SOURCE_DOWNLOAD_BYTES = 128 * 1024 ** 3;

export type StorageUploadTarget =
	| {
			type: "put";
			url: string;
			ifNoneMatch?: "*";
			recordingAttempt?: RecordingUploadAttempt;
	  }
	| {
			type: "multipart";
			videoId: string;
			generation?: string;
			attemptId?: string;
			key: string;
			uploadId: string;
			partSize: number;
			signPartUrl: string;
			completeUrl: string;
			abortUrl: string;
			webhookSecret?: string;
			loomImportAttemptId?: string;
	  };

export interface StorageUploadReceipt {
	objectIdentity?: string;
}

type UploadedPart = {
	partNumber: number;
	etag: string;
	size: number;
};

export interface VideoProcessingOptions {
	maxWidth?: number;
	maxHeight?: number;
	videoBitrate?: string;
	audioBitrate?: string;
	crf?: number;
	preset?: "ultrafast" | "fast" | "medium" | "slow";
	remuxOnly?: boolean;
	normalizeH264Level?: boolean;
	timeoutMs?: number;
}

export interface ThumbnailOptions {
	timestamp?: number;
	width?: number;
	height?: number;
	quality?: number;
}

export interface PreviewGifOptions {
	startTime?: number;
	duration?: number;
	fps?: number;
	maxDimension?: number;
	colors?: number;
	maxBytes?: number;
	timeoutMs?: number;
}

export interface ResilientInputFlags {
	errDetectIgnoreErr?: boolean;
	genPts?: boolean;
	discardCorrupt?: boolean;
	maxMuxingQueueSize?: number;
}

interface PreviewGifAttempt {
	startTime: number;
	duration: number;
	fps: number;
	maxDimension: number;
	colors: number;
	timeoutMs: number;
}

interface XmlElementBlock {
	attributes: Record<string, string>;
	content: string;
}

interface DashSegment {
	duration: number;
	url: string;
}

interface DashRepresentationPlaylist {
	type: "audio" | "video";
	bandwidth: number;
	codecs: string | null;
	width: number | null;
	height: number | null;
	path: string;
}

export interface FfmpegHlsCapabilities {
	allowedSegmentExtensions: boolean;
	extensionPicky: boolean;
}

const LEGACY_FFMPEG_HLS_CAPABILITIES: FfmpegHlsCapabilities = {
	allowedSegmentExtensions: false,
	extensionPicky: false,
};

let ffmpegHlsCapabilitiesPromise: Promise<FfmpegHlsCapabilities> | undefined;

const DEFAULT_OPTIONS: Required<VideoProcessingOptions> = {
	maxWidth: 1920,
	maxHeight: 1080,
	videoBitrate: "5M",
	audioBitrate: "128k",
	crf: 23,
	preset: "medium",
	remuxOnly: false,
	normalizeH264Level: false,
	timeoutMs: PROCESS_TIMEOUT_MS,
};

const DEFAULT_THUMBNAIL_OPTIONS: Required<ThumbnailOptions> = {
	timestamp: 1,
	width: 1280,
	height: 720,
	quality: 85,
};

const DEFAULT_PREVIEW_GIF_OPTIONS: Required<PreviewGifOptions> = {
	startTime: 1,
	duration: 4,
	fps: 8,
	maxDimension: 480,
	colors: 48,
	maxBytes: 1_500_000,
	timeoutMs: PREVIEW_GIF_TIMEOUT_MS,
};

export function normalizeVideoInputExtension(
	inputExtension: string | undefined,
): `.${string}` {
	if (!inputExtension) return ".mp4";
	const normalized = inputExtension.trim().toLowerCase();
	if (!normalized) return ".mp4";
	const extension = normalized.startsWith(".") ? normalized : `.${normalized}`;
	return isMediaFileExtension(extension) ? (extension as `.${string}`) : ".mp4";
}

function isHlsUrl(url: string): boolean {
	return (url.split("?")[0] ?? "").toLowerCase().endsWith(".m3u8");
}

function isMpdUrl(url: string): boolean {
	return (url.split("?")[0] ?? "").toLowerCase().endsWith(".mpd");
}

function isStreamingUrl(url: string): boolean {
	return isHlsUrl(url) || isMpdUrl(url);
}

function withQuery(url: string, query: string): string {
	if (!query || url.includes("?")) return url;
	return `${url}${query}`;
}

function resolveResourceUrl(
	resource: string,
	baseUrl: string,
	query: string,
): string {
	const resolved = new URL(resource, baseUrl);
	if (resolved.protocol !== "http:" && resolved.protocol !== "https:") {
		throw new Error(
			`Unsupported media resource protocol: ${resolved.protocol}`,
		);
	}

	return withQuery(resolved.toString(), query);
}

function getFetchSignal(timeoutMs: number, abortSignal?: AbortSignal) {
	const timeoutSignal = AbortSignal.timeout(timeoutMs);
	return abortSignal
		? AbortSignal.any([abortSignal, timeoutSignal])
		: timeoutSignal;
}

function redactUrl(value: string): string {
	try {
		const url = new URL(value);
		if (url.protocol === "file:") {
			return url.pathname;
		}
		return `${url.origin}${url.pathname}`;
	} catch {
		return value.split("?")[0] ?? value;
	}
}

function redactUrlQueries(value: string): string {
	return value.replace(/https?:\/\/[^\s"'<>]+/g, (url) => redactUrl(url));
}

function escapeXmlAttribute(value: string): string {
	return value.replace(/[&<>"']/g, (char) => {
		switch (char) {
			case "&":
				return "&amp;";
			case "<":
				return "&lt;";
			case ">":
				return "&gt;";
			case '"':
				return "&quot;";
			default:
				return "&apos;";
		}
	});
}

const MAX_MANIFEST_BYTES = 8 * 1024 * 1024;
const MAX_HLS_PLAYLISTS = 256;
const MAX_HLS_PLAYLIST_CONCURRENCY = 4;

interface ManifestFetchState {
	fetcher: typeof fetch;
	controller: AbortController;
	signal: AbortSignal;
	fetched: number;
	active: number;
	waiting: (() => void)[];
}

function createManifestFetchState(
	rootUrl: string,
	abortSignal?: AbortSignal,
): ManifestFetchState {
	const controller = new AbortController();
	const signal = abortSignal
		? AbortSignal.any([controller.signal, abortSignal])
		: controller.signal;
	return {
		fetcher: createGuardedMediaFetch(rootUrl, { fetchImpl: fetch }),
		controller,
		signal,
		fetched: 0,
		active: 0,
		waiting: [],
	};
}

async function fetchManifestText(
	url: string,
	label: string,
	state: ManifestFetchState,
): Promise<{ content: string; url: string }> {
	state.signal.throwIfAborted();
	if (++state.fetched > MAX_HLS_PLAYLISTS) {
		throw new Error("Playlist resource count limit exceeded");
	}
	if (state.active >= MAX_HLS_PLAYLIST_CONCURRENCY) {
		await new Promise<void>((resolve) => state.waiting.push(resolve));
	} else {
		state.active++;
	}
	try {
		state.signal.throwIfAborted();
		const response = await state.fetcher(url, {
			signal: getFetchSignal(DOWNLOAD_TIMEOUT_MS, state.signal),
		});
		if (!response.ok) {
			await response.body?.cancel().catch(() => {});
			throw new Error(
				`Failed to fetch ${label}: ${response.status} ${response.statusText}`,
			);
		}
		if (!response.body) {
			return { content: "", url: response.url || url };
		}
		const chunks: Uint8Array[] = [];
		let totalBytes = 0;
		const reader = response.body.getReader();
		try {
			while (true) {
				state.signal.throwIfAborted();
				const { done, value } = await reader.read();
				if (done) break;
				totalBytes += value.byteLength;
				if (totalBytes > MAX_MANIFEST_BYTES) {
					throw new Error("Media manifest size limit exceeded");
				}
				chunks.push(value);
			}
		} finally {
			await reader.cancel().catch(() => {});
			reader.releaseLock();
		}
		return {
			content: Buffer.concat(chunks).toString("utf8"),
			url: response.url || url,
		};
	} finally {
		const next = state.waiting.shift();
		if (next) next();
		else state.active--;
	}
}

export async function materializeHlsPlaylist(
	playlistUrl: string,
	dirPath: string,
	cache = new Map<string, string>(),
	abortSignal?: AbortSignal,
	state?: ManifestFetchState,
): Promise<string> {
	const activeState =
		state ?? createManifestFetchState(playlistUrl, abortSignal);
	const cached = cache.get(playlistUrl);
	if (cached) return cached;

	const manifest = await fetchManifestText(
		playlistUrl,
		"HLS playlist",
		activeState,
	);
	const content = manifest.content;
	const parsedUrl = new URL(manifest.url);
	const baseUrl = new URL(".", parsedUrl).toString();
	const query = parsedUrl.search;
	const filePath = join(dirPath, `${randomUUID()}.m3u8`);

	cache.set(playlistUrl, filePath);

	const tasks = content.split("\n").map(async (line) => {
		const trimmed = line.trim();

		if (!trimmed) return line;

		if (!trimmed.startsWith("#")) {
			const resolved = resolveResourceUrl(trimmed, baseUrl, query);
			return isHlsUrl(resolved)
				? await materializeHlsPlaylist(
						resolved,
						dirPath,
						cache,
						activeState.signal,
						activeState,
					)
				: resolved;
		}

		if (!line.includes('URI="')) return line;

		const matches = [...line.matchAll(/URI="([^"]+)"/g)];
		let rewritten = line;

		for (const match of matches) {
			const original = match[1];
			if (!original) continue;

			const resolved = resolveResourceUrl(original, baseUrl, query);
			const replacement = isHlsUrl(resolved)
				? await materializeHlsPlaylist(
						resolved,
						dirPath,
						cache,
						activeState.signal,
						activeState,
					)
				: resolved;

			rewritten = rewritten.replace(
				`URI="${original}"`,
				`URI="${replacement}"`,
			);
		}

		return rewritten;
	});

	let lines: string[];
	try {
		lines = await Promise.all(tasks);
	} catch (error) {
		activeState.controller.abort(error);
		await Promise.allSettled(tasks);
		throw error;
	}

	await writeFile(filePath, lines.join("\n"));
	return filePath;
}

interface DashBaseFrame {
	inherited: string;
	effective: string;
	hasBaseUrl: boolean;
}

function rewriteDashAttributes(
	attributes: string,
	base: string,
	query: string,
): string {
	return attributes.replace(
		/([\w:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g,
		(
			original: string,
			attribute: string,
			doubleQuoted: string | undefined,
			singleQuoted: string | undefined,
		) => {
			if (
				![
					"initialization",
					"media",
					"sourceurl",
					"xlink:href",
					"href",
				].includes(attribute.toLowerCase())
			)
				return original;
			const resource = doubleQuoted ?? singleQuoted ?? "";
			if (!resource) return `${attribute}=""`;
			const resolved = resolveResourceUrl(
				decodeXmlAttribute(resource),
				base,
				query,
			);
			return `${attribute}="${escapeXmlAttribute(resolved)}"`;
		},
	);
}

function rewriteDashManifest(
	content: string,
	manifestBase: string,
	query: string,
): string {
	const frames: DashBaseFrame[] = [
		{ inherited: manifestBase, effective: manifestBase, hasBaseUrl: false },
	];
	const pattern =
		/<!--[\s\S]*?-->|<!\[CDATA\[[\s\S]*?\]\]>|<(BaseURL|Location)\b([^>]*)>([\s\S]*?)<\/\1>|<\/([A-Za-z0-9:_-]+)\s*>|<([A-Za-z0-9:_-]+)\b([^>]*?)(\/)?\s*>/gi;
	let xml = "";
	let cursor = 0;

	for (const match of content.matchAll(pattern)) {
		const index = match.index ?? 0;
		xml += content.slice(cursor, index);
		cursor = index + match[0].length;
		if (match[0].startsWith("<!--") || match[0].startsWith("<![")) {
			xml += match[0];
			continue;
		}

		const baseElement = match[1];
		if (baseElement) {
			// MPD@Location points at a refreshed manifest, not at media. Drop it so
			// the materialized copy stays static and does not alter segment bases.
			if (baseElement.toLowerCase() === "location") continue;

			const frame = frames[frames.length - 1] ?? {
				inherited: manifestBase,
				effective: manifestBase,
				hasBaseUrl: false,
			};
			// Sibling BaseURLs are alternatives, so each resolves against the
			// enclosing element's base rather than the previous sibling.
			const resolved = resolveResourceUrl(
				decodeXmlAttribute((match[3] ?? "").trim()),
				frame.inherited,
				query,
			);
			if (!frame.hasBaseUrl) {
				frame.hasBaseUrl = true;
				frame.effective = new URL(resolved).pathname.endsWith("/")
					? new URL(".", resolved).toString()
					: resolved;
			}
			const attrs = rewriteDashAttributes(
				match[2] ?? "",
				frame.effective,
				query,
			);
			xml += `<${baseElement}${attrs}>${escapeXmlAttribute(resolved)}</${baseElement}>`;
			continue;
		}

		if (match[4]) {
			if (frames.length > 1) frames.pop();
			xml += match[0];
			continue;
		}

		const base = frames[frames.length - 1]?.effective ?? manifestBase;
		const attributes = rewriteDashAttributes(match[6] ?? "", base, query);
		const selfClosing = Boolean(match[7]);
		xml += `<${match[5]}${attributes}${selfClosing ? " />" : ">"}`;
		if (!selfClosing) {
			frames.push({ inherited: base, effective: base, hasBaseUrl: false });
		}
	}

	return xml + content.slice(cursor);
}

export async function materializeMpdManifest(
	manifestUrl: string,
	dirPath: string,
	abortSignal?: AbortSignal,
): Promise<string> {
	const manifest = await fetchManifestText(
		manifestUrl,
		"DASH manifest",
		createManifestFetchState(manifestUrl, abortSignal),
	);
	const parsedUrl = new URL(manifest.url);
	const filePath = join(dirPath, `${randomUUID()}.mpd`);
	const rewritten = rewriteDashManifest(
		manifest.content,
		new URL(".", parsedUrl).toString(),
		parsedUrl.search,
	);

	await writeFile(filePath, rewritten);
	return filePath;
}

function decodeXmlAttribute(value: string): string {
	return value
		.replace(/&quot;/g, '"')
		.replace(/&apos;/g, "'")
		.replace(/&lt;/g, "<")
		.replace(/&gt;/g, ">")
		.replace(/&amp;/g, "&");
}

function parseXmlAttributes(source: string): Record<string, string> {
	const attributes: Record<string, string> = {};
	const attributePattern = /([\w:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g;
	let match = attributePattern.exec(source);

	while (match) {
		const name = match[1];
		if (name) {
			attributes[name] = decodeXmlAttribute(match[2] ?? match[3] ?? "");
		}
		match = attributePattern.exec(source);
	}

	return attributes;
}

function getXmlElementBlocks(
	source: string,
	tagName: string,
): XmlElementBlock[] {
	const blocks: XmlElementBlock[] = [];
	const pairedPattern = new RegExp(
		`<${tagName}\\b([^>]*)>([\\s\\S]*?)<\\/${tagName}>`,
		"gi",
	);
	const selfClosingPattern = new RegExp(`<${tagName}\\b([^>]*)\\/\\s*>`, "gi");
	let match = pairedPattern.exec(source);

	while (match) {
		blocks.push({
			attributes: parseXmlAttributes(match[1] ?? ""),
			content: match[2] ?? "",
		});
		match = pairedPattern.exec(source);
	}

	match = selfClosingPattern.exec(source);
	while (match) {
		blocks.push({
			attributes: parseXmlAttributes(match[1] ?? ""),
			content: "",
		});
		match = selfClosingPattern.exec(source);
	}

	return blocks;
}

function getFirstXmlElementBlock(
	source: string,
	tagName: string,
): XmlElementBlock | null {
	return getXmlElementBlocks(source, tagName)[0] ?? null;
}

function getTextElementValue(source: string, tagName: string): string | null {
	const pattern = new RegExp(
		`<${tagName}\\b[^>]*>([\\s\\S]*?)<\\/${tagName}>`,
		"i",
	);
	const match = source.match(pattern);
	const value = match?.[1]?.trim();
	return value ? decodeXmlAttribute(value) : null;
}

function parseNumber(value: string | undefined): number | null {
	if (!value) return null;

	const parsed = Number(value);
	return Number.isFinite(parsed) ? parsed : null;
}

function parsePositiveNumber(value: string | undefined): number | null {
	const parsed = parseNumber(value);
	return parsed !== null && parsed > 0 ? parsed : null;
}

function parseIsoDurationSeconds(value: string | undefined): number | null {
	if (!value) return null;

	const match = value.match(
		/^P(?:(\d+(?:\.\d+)?)Y)?(?:(\d+(?:\.\d+)?)M)?(?:(\d+(?:\.\d+)?)D)?(?:T(?:(\d+(?:\.\d+)?)H)?(?:(\d+(?:\.\d+)?)M)?(?:(\d+(?:\.\d+)?)S)?)?$/,
	);
	if (!match) return null;

	const days = Number.parseFloat(match[3] ?? "0");
	const hours = Number.parseFloat(match[4] ?? "0");
	const minutes = Number.parseFloat(match[5] ?? "0");
	const seconds = Number.parseFloat(match[6] ?? "0");

	return days * 86_400 + hours * 3_600 + minutes * 60 + seconds;
}

function inferDashTrackType(
	representationAttrs: Record<string, string>,
	adaptationAttrs: Record<string, string>,
): "audio" | "video" | null {
	const contentType =
		representationAttrs.contentType ?? adaptationAttrs.contentType ?? "";
	const mimeType =
		representationAttrs.mimeType ?? adaptationAttrs.mimeType ?? "";
	const codecs = representationAttrs.codecs ?? adaptationAttrs.codecs ?? "";
	const combined = `${contentType} ${mimeType} ${codecs}`.toLowerCase();

	if (combined.includes("video") || combined.includes("avc")) return "video";
	if (
		combined.includes("audio") ||
		combined.includes("mp4a") ||
		combined.includes("opus")
	) {
		return "audio";
	}

	return null;
}

function getDashResourceBaseUrl(
	manifestBaseUrl: string,
	adaptationContent: string,
	representationContent: string,
): string {
	const adaptationPrefix =
		adaptationContent.split(/<Representation\b/i)[0] ?? "";
	const adaptationBaseUrl = getTextElementValue(adaptationPrefix, "BaseURL");
	const representationBaseUrl = getTextElementValue(
		representationContent,
		"BaseURL",
	);
	const baseUrl = adaptationBaseUrl
		? resolveResourceUrl(adaptationBaseUrl, manifestBaseUrl, "")
		: manifestBaseUrl;

	return representationBaseUrl
		? resolveResourceUrl(representationBaseUrl, baseUrl, "")
		: baseUrl;
}

function substituteDashTemplate(
	template: string,
	values: {
		bandwidth: number;
		number: number;
		representationId: string;
		time: number;
	},
): string {
	const literalDollar = "\0DOLLAR\0";
	return template
		.replace(/\$\$/g, literalDollar)
		.replace(
			/\$(RepresentationID|Bandwidth|Number|Time)(%0(\d+)d)?\$/g,
			(
				_,
				token: string,
				_format: string | undefined,
				width: string | undefined,
			) => {
				const rawValue =
					token === "RepresentationID"
						? values.representationId
						: token === "Bandwidth"
							? values.bandwidth.toString()
							: token === "Number"
								? values.number.toString()
								: values.time.toString();

				return width ? rawValue.padStart(Number(width), "0") : rawValue;
			},
		)
		.replaceAll(literalDollar, "$");
}

function buildDashSegments(
	templateAttrs: Record<string, string>,
	templateContent: string,
	representationId: string,
	bandwidth: number,
	resourceBaseUrl: string,
	query: string,
	presentationDuration: number | null,
	maxSegments: number,
): DashSegment[] {
	const media = templateAttrs.media;
	if (!media) {
		throw new Error("DASH SegmentTemplate is missing a media attribute");
	}

	const timescale = parsePositiveNumber(templateAttrs.timescale) ?? 1;
	const startNumber = parseNumber(templateAttrs.startNumber) ?? 1;
	const timeline = getFirstXmlElementBlock(templateContent, "SegmentTimeline");
	const totalDurationTicks =
		presentationDuration !== null
			? Math.ceil(presentationDuration * timescale)
			: null;
	const segments: DashSegment[] = [];
	const assertWithinLimit = (count: number) => {
		if (count > maxSegments) {
			throw new Error(
				`DASH manifest lists more than ${MAX_DASH_SEGMENTS} segments`,
			);
		}
	};

	if (timeline) {
		const timelineSegments = getXmlElementBlocks(timeline.content, "S");
		let currentTime = 0;
		let number = startNumber;

		for (const [index, segment] of timelineSegments.entries()) {
			if (parseNumber(segment.attributes.d) === 0) {
				number++;
				continue;
			}
			const duration = parsePositiveNumber(segment.attributes.d);
			if (!duration) {
				throw new Error("DASH SegmentTimeline entry is missing duration");
			}

			const explicitTime = parseNumber(segment.attributes.t);
			if (explicitTime !== null) currentTime = explicitTime;

			const repeat = parseNumber(segment.attributes.r) ?? 0;
			let count = repeat + 1;

			if (repeat < 0) {
				const nextTime = parseNumber(timelineSegments[index + 1]?.attributes.t);
				const endTime = nextTime ?? totalDurationTicks;
				if (endTime === null) {
					throw new Error(
						"DASH SegmentTimeline with open-ended repeat requires a duration",
					);
				}
				count = Math.max(0, Math.ceil((endTime - currentTime) / duration));
			}
			assertWithinLimit(segments.length + count);

			for (let offset = 0; offset < count; offset++) {
				const time = currentTime + duration * offset;
				const resource = substituteDashTemplate(media, {
					bandwidth,
					number: number++,
					representationId,
					time,
				});

				segments.push({
					duration: duration / timescale,
					url: resolveResourceUrl(resource, resourceBaseUrl, query),
				});
			}

			currentTime += duration * count;
		}

		return segments;
	}

	const duration = parsePositiveNumber(templateAttrs.duration);
	if (!duration || totalDurationTicks === null) {
		throw new Error(
			"DASH SegmentTemplate requires duration plus mediaPresentationDuration or SegmentTimeline",
		);
	}

	const segmentCount = Math.max(1, Math.ceil(totalDurationTicks / duration));
	assertWithinLimit(segmentCount);
	for (let index = 0; index < segmentCount; index++) {
		const remainingDuration = totalDurationTicks - duration * index;
		const segmentDuration = Math.min(duration, remainingDuration);
		const number = startNumber + index;
		const time = duration * index;
		const resource = substituteDashTemplate(media, {
			bandwidth,
			number,
			representationId,
			time,
		});

		segments.push({
			duration: segmentDuration / timescale,
			url: resolveResourceUrl(resource, resourceBaseUrl, query),
		});
	}

	return segments;
}

function quoteHlsAttribute(value: string): string {
	return `"${value.replace(/"/g, "%22").replace(/[\r\n]/g, "")}"`;
}

export async function writeDashRepresentationPlaylist(
	dirPath: string,
	initUrl: string,
	segments: DashSegment[],
): Promise<string> {
	if (segments.length === 0) {
		throw new Error("DASH manifest did not resolve any media segments");
	}

	const longestSegment = segments.reduce(
		(longest, segment) => Math.max(longest, segment.duration),
		0,
	);
	const targetDuration = Math.max(1, Math.ceil(longestSegment));
	const playlistPath = join(dirPath, `${randomUUID()}.m3u8`);
	const lines = [
		"#EXTM3U",
		"#EXT-X-VERSION:7",
		"#EXT-X-PLAYLIST-TYPE:VOD",
		`#EXT-X-TARGETDURATION:${targetDuration}`,
		`#EXT-X-MAP:URI=${quoteHlsAttribute(initUrl)}`,
		...segments.flatMap((segment) => [
			`#EXTINF:${segment.duration.toFixed(6)},`,
			segment.url,
		]),
		"#EXT-X-ENDLIST",
	];

	await writeFile(playlistPath, lines.join("\n"));
	return playlistPath;
}

function getMasterPlaylistCodecs(
	video: DashRepresentationPlaylist,
	audio: DashRepresentationPlaylist | null,
): string | null {
	const codecs = [video.codecs, audio?.codecs].filter(
		(codec): codec is string => Boolean(codec),
	);
	return codecs.length > 0 ? [...new Set(codecs)].join(",") : null;
}

function shouldFallbackToGenericMpd(error: unknown): boolean {
	return error instanceof Error && error.message.startsWith("DASH ");
}

export interface StreamingInputOptions {
	allowAudioOnly?: boolean;
}

export async function materializeMpdAsHlsPlaylist(
	manifestUrl: string,
	dirPath: string,
	abortSignal?: AbortSignal,
	options: StreamingInputOptions = {},
): Promise<string> {
	const manifest = await fetchManifestText(
		manifestUrl,
		"DASH manifest",
		createManifestFetchState(manifestUrl, abortSignal),
	);
	const content = manifest.content;
	const sanitizedContent = content.replace(/<!--[\s\S]*?-->/g, "");
	const parsedUrl = new URL(manifest.url);
	const manifestBaseUrl = new URL(".", parsedUrl).toString();
	const query = parsedUrl.search;
	const mpdAttrs = parseXmlAttributes(
		sanitizedContent.match(/<MPD\b([^>]*)>/i)?.[1] ?? "",
	);
	const periods = getXmlElementBlocks(sanitizedContent, "Period");
	const periodContent =
		periods.length > 0 ? (periods[0]?.content ?? "") : sanitizedContent;
	const periodAttrs = periods[0]?.attributes ?? {};
	const presentationDuration =
		parseIsoDurationSeconds(periodAttrs.duration) ??
		parseIsoDurationSeconds(mpdAttrs.mediaPresentationDuration);
	const playlists: DashRepresentationPlaylist[] = [];
	const periodTemplate = getFirstXmlElementBlock(
		periodContent.split(/<AdaptationSet\b/i)[0] ?? "",
		"SegmentTemplate",
	);
	let segmentTotal = 0;
	let declaresNonAudio = false;

	for (const adaptation of getXmlElementBlocks(
		periodContent,
		"AdaptationSet",
	)) {
		const representationBlocks = getXmlElementBlocks(
			adaptation.content,
			"Representation",
		);
		const adaptationTemplateContent =
			adaptation.content.split(/<Representation\b/i)[0] ?? adaptation.content;
		const adaptationTemplate = getFirstXmlElementBlock(
			adaptationTemplateContent,
			"SegmentTemplate",
		);

		for (const representation of representationBlocks) {
			const type = inferDashTrackType(
				representation.attributes,
				adaptation.attributes,
			);
			if (type !== "audio") declaresNonAudio = true;
			if (!type) continue;

			const representationTemplate = getFirstXmlElementBlock(
				representation.content,
				"SegmentTemplate",
			);
			const template =
				representationTemplate ?? adaptationTemplate ?? periodTemplate;
			if (!template) continue;

			const templateContent =
				[representationTemplate, adaptationTemplate, periodTemplate]
					.map((entry) => entry?.content ?? "")
					.find((entryContent) =>
						getFirstXmlElementBlock(entryContent, "SegmentTimeline"),
					) ?? template.content;
			const templateAttrs = {
				...(periodTemplate?.attributes ?? {}),
				...(adaptationTemplate?.attributes ?? {}),
				...template.attributes,
			};
			const initialization = templateAttrs.initialization;
			if (!initialization) {
				throw new Error(
					"DASH SegmentTemplate is missing an initialization attribute",
				);
			}

			const bandwidth =
				parsePositiveNumber(representation.attributes.bandwidth) ??
				parsePositiveNumber(adaptation.attributes.bandwidth) ??
				1_000_000;
			const representationId = representation.attributes.id ?? randomUUID();
			const resourceBaseUrl = getDashResourceBaseUrl(
				manifestBaseUrl,
				adaptation.content,
				representation.content,
			);
			const initResource = substituteDashTemplate(initialization, {
				bandwidth,
				number: parseNumber(templateAttrs.startNumber) ?? 1,
				representationId,
				time: 0,
			});
			const initUrl = resolveResourceUrl(initResource, resourceBaseUrl, query);
			const segments = buildDashSegments(
				templateAttrs,
				templateContent,
				representationId,
				bandwidth,
				resourceBaseUrl,
				query,
				presentationDuration,
				MAX_DASH_SEGMENTS - segmentTotal,
			);
			segmentTotal += segments.length;
			const path = await writeDashRepresentationPlaylist(
				dirPath,
				initUrl,
				segments,
			);

			playlists.push({
				type,
				bandwidth,
				codecs:
					representation.attributes.codecs ??
					adaptation.attributes.codecs ??
					null,
				width:
					parsePositiveNumber(representation.attributes.width) ??
					parsePositiveNumber(adaptation.attributes.width),
				height:
					parsePositiveNumber(representation.attributes.height) ??
					parsePositiveNumber(adaptation.attributes.height),
				path,
			});
		}
	}

	const videoPlaylists = playlists.filter(
		(playlist) => playlist.type === "video",
	);
	const audioPlaylists = playlists.filter(
		(playlist) => playlist.type === "audio",
	);

	const audioOnly =
		videoPlaylists.length === 0 &&
		!declaresNonAudio &&
		options.allowAudioOnly === true;
	const variants = audioOnly ? audioPlaylists.slice(0, 1) : videoPlaylists;

	if (variants.length === 0) {
		throw new Error("DASH manifest did not contain a supported video track");
	}

	const masterPath = join(dirPath, `${randomUUID()}.m3u8`);
	const defaultAudio = audioOnly ? null : (audioPlaylists[0] ?? null);
	const lines = ["#EXTM3U", "#EXT-X-VERSION:7"];

	if (defaultAudio) {
		lines.push(
			`#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="dash-audio",NAME="audio",DEFAULT=YES,AUTOSELECT=YES,URI=${quoteHlsAttribute(defaultAudio.path)}`,
		);
	}

	for (const video of variants) {
		const attributes = [
			`BANDWIDTH=${Math.round(video.bandwidth + (defaultAudio?.bandwidth ?? 0))}`,
		];
		const codecs = getMasterPlaylistCodecs(video, defaultAudio);

		if (video.width && video.height) {
			attributes.push(`RESOLUTION=${video.width}x${video.height}`);
		}
		if (codecs) {
			attributes.push(`CODECS=${quoteHlsAttribute(codecs)}`);
		}
		if (defaultAudio) {
			attributes.push(`AUDIO=${quoteHlsAttribute("dash-audio")}`);
		}

		lines.push(`#EXT-X-STREAM-INF:${attributes.join(",")}`, video.path);
	}

	await writeFile(masterPath, lines.join("\n"));
	return masterPath;
}

export async function materializeStreamingInput(
	videoUrl: string,
	dirPath: string,
	abortSignal?: AbortSignal,
	trustedHosts?: readonly string[],
	options: StreamingInputOptions = {},
): Promise<string> {
	let inputPath: string;

	if (isStreamingUrl(videoUrl))
		assertTrustedStreamingUrl(videoUrl, trustedHosts);

	if (isHlsUrl(videoUrl)) {
		inputPath = await materializeHlsPlaylist(
			videoUrl,
			dirPath,
			undefined,
			abortSignal,
		);
	} else if (isMpdUrl(videoUrl)) {
		try {
			inputPath = await materializeMpdAsHlsPlaylist(
				videoUrl,
				dirPath,
				abortSignal,
				options,
			);
		} catch (err) {
			if (!shouldFallbackToGenericMpd(err)) throw err;
			inputPath = await materializeMpdManifest(videoUrl, dirPath, abortSignal);
		}
	} else {
		return videoUrl;
	}

	for (const entry of await readdir(dirPath)) {
		if (!entry.endsWith(".m3u8") && !entry.endsWith(".mpd")) continue;
		const content = await file(join(dirPath, entry)).text();
		if (/\b(?:file|data):/i.test(content)) {
			throw new Error("Unsupported manifest resource protocol");
		}
	}

	trustLocalPlaylist(inputPath);
	return inputPath;
}

async function drainStream(
	stream: ReadableStream<Uint8Array> | null,
): Promise<void> {
	if (!stream) return;
	try {
		const reader = stream.getReader();
		while (true) {
			const { done } = await reader.read();
			if (done) break;
		}
		reader.releaseLock();
	} catch {}
}

async function readStreamWithLimit(
	stream: ReadableStream<Uint8Array>,
	maxBytes: number,
): Promise<string> {
	const reader = stream.getReader();
	const chunks: Uint8Array[] = [];
	let totalBytes = 0;

	try {
		while (true) {
			const { done, value } = await reader.read();
			if (done) break;
			if (totalBytes < maxBytes) {
				const remainingBytes = maxBytes - totalBytes;
				const chunk =
					value.length > remainingBytes
						? value.slice(0, remainingBytes)
						: value;
				chunks.push(chunk);
				totalBytes += chunk.length;
			}
		}
	} finally {
		reader.releaseLock();
	}

	const decoder = new TextDecoder();
	return chunks
		.map((chunk) => decoder.decode(chunk, { stream: true }))
		.join("");
}

async function readStorageResponseBody(response: Response): Promise<string> {
	return response.body
		? await readStreamWithLimit(response.body, STORAGE_ERROR_BODY_LIMIT_BYTES)
		: "";
}

function storageResponseErrorFromBody(
	prefix: string,
	response: Response,
	body: string,
): Error {
	const details = body.trim();
	return new Error(
		`${prefix}: ${response.status} ${response.statusText}${details ? ` ${details}` : ""}`,
	);
}

async function storageResponseError(
	prefix: string,
	response: Response,
): Promise<Error> {
	return storageResponseErrorFromBody(
		prefix,
		response,
		await readStorageResponseBody(response),
	);
}

function parseProgressFromStderr(
	stderrLine: string,
	totalDurationUs: number,
): number | null {
	const match = stderrLine.match(/out_time_us=(\d+)/);
	if (!match) return null;
	const currentUs = Number.parseInt(match[1] ?? "0", 10);
	return Math.min(100, (currentUs / totalDurationUs) * 100);
}

async function runFfmpegCommand(
	args: string[],
	timeoutMs: number,
	abortSignal?: AbortSignal,
): Promise<void> {
	if (abortSignal?.aborted) throw new Error("Video processing was cancelled");
	const proc = registerSubprocess(
		spawn({
			cmd: args,
			stdout: "pipe",
			stderr: "pipe",
		}),
	);
	let abortCleanup: (() => void) | undefined;
	if (abortSignal) {
		abortCleanup = () => {
			void terminateProcess(proc);
		};
		abortSignal.addEventListener("abort", abortCleanup, { once: true });
	}

	try {
		if (abortSignal?.aborted) throw new Error("Video processing was cancelled");
		await withTimeout(
			(async () => {
				void drainStream(proc.stdout as ReadableStream<Uint8Array>);

				const stderrText = await readStreamWithLimit(
					proc.stderr as ReadableStream<Uint8Array>,
					MAX_STDERR_BYTES,
				);

				const exitCode = await proc.exited;

				if (exitCode !== 0) {
					throw new Error(
						`FFmpeg exited with code ${exitCode}. Last stderr: ${redactUrlQueries(stderrText).slice(-2000)}`,
					);
				}
			})(),
			timeoutMs,
			() => terminateProcess(proc),
		);
	} finally {
		if (abortCleanup) {
			abortSignal?.removeEventListener("abort", abortCleanup);
		}
		await terminateProcess(proc);
	}
}

export function parseFfmpegHlsCapabilities(
	helpText: string,
): FfmpegHlsCapabilities {
	return {
		allowedSegmentExtensions: helpText.includes("-allowed_segment_extensions"),
		extensionPicky: helpText.includes("-extension_picky"),
	};
}

async function detectFfmpegHlsCapabilities(): Promise<FfmpegHlsCapabilities> {
	const proc = registerSubprocess(
		spawn({
			cmd: ["ffmpeg", "-hide_banner", "-h", "demuxer=hls"],
			stdout: "pipe",
			stderr: "pipe",
		}),
	);

	try {
		const [stdoutText, stderrText, exitCode] = await withTimeout(
			Promise.all([
				readStreamWithLimit(
					proc.stdout as ReadableStream<Uint8Array>,
					MAX_STDERR_BYTES,
				),
				readStreamWithLimit(
					proc.stderr as ReadableStream<Uint8Array>,
					MAX_STDERR_BYTES,
				),
				proc.exited,
			]),
			FFMPEG_HLS_CAPABILITY_TIMEOUT_MS,
			() => terminateProcess(proc),
		);

		if (exitCode !== 0) {
			throw new Error(
				`Failed to inspect FFmpeg HLS options: ${stderrText.slice(-1000)}`,
			);
		}

		return parseFfmpegHlsCapabilities(`${stdoutText}\n${stderrText}`);
	} finally {
		await terminateProcess(proc);
	}
}

export async function getFfmpegHlsCapabilities(): Promise<FfmpegHlsCapabilities> {
	const capabilitiesPromise =
		ffmpegHlsCapabilitiesPromise ?? detectFfmpegHlsCapabilities();
	ffmpegHlsCapabilitiesPromise = capabilitiesPromise;

	try {
		return await capabilitiesPromise;
	} catch (error) {
		if (ffmpegHlsCapabilitiesPromise === capabilitiesPromise) {
			ffmpegHlsCapabilitiesPromise = undefined;
		}
		throw error;
	}
}

export function buildStreamingDownloadFfmpegArgs(
	inputPath: string,
	outputPath: string,
	capabilities: FfmpegHlsCapabilities = LEGACY_FFMPEG_HLS_CAPABILITIES,
): string[] {
	return [
		"ffmpeg",
		"-threads",
		"2",
		"-protocol_whitelist",
		"file,http,https,tcp,tls,crypto,data",
		"-allowed_extensions",
		"ALL",
		...(capabilities.allowedSegmentExtensions
			? ["-allowed_segment_extensions", "ALL"]
			: []),
		...(capabilities.extensionPicky ? ["-extension_picky", "0"] : []),
		"-i",
		inputPath,
		"-map",
		"0",
		"-c",
		"copy",
		"-y",
		outputPath,
	];
}

export async function estimateMaterializedStreamingDurationSeconds(
	dirPath: string,
): Promise<number | null> {
	let longestDuration = 0;

	for (const entry of await readdir(dirPath)) {
		if (!entry.endsWith(".m3u8") && !entry.endsWith(".mpd")) continue;
		const content = await file(join(dirPath, entry)).text();

		if (entry.endsWith(".mpd")) {
			const durationAttribute = content.match(
				/\bmediaPresentationDuration\s*=\s*["']([^"']+)["']/i,
			)?.[1];
			const duration = parseIsoDurationSeconds(durationAttribute);
			if (duration) longestDuration = Math.max(longestDuration, duration);
			continue;
		}

		let playlistDuration = 0;
		for (const match of content.matchAll(/^#EXTINF:([\d.]+)/gm)) {
			const segmentDuration = Number(match[1]);
			if (Number.isFinite(segmentDuration) && segmentDuration > 0) {
				playlistDuration += segmentDuration;
			}
		}
		longestDuration = Math.max(longestDuration, playlistDuration);
	}

	return longestDuration > 0 ? longestDuration : null;
}

function getStreamingDownloadTimeoutMs(durationSeconds: number | null): number {
	if (!durationSeconds) return DOWNLOAD_TIMEOUT_MS;

	return Math.min(
		MAX_DOWNLOAD_TIMEOUT_MS,
		Math.max(
			DOWNLOAD_TIMEOUT_MS,
			Math.ceil(durationSeconds * STREAMING_DOWNLOAD_TIMEOUT_PER_SECOND_MS),
		),
	);
}

async function downloadStreamingVideoToTemp(
	videoUrl: string,
	abortSignal?: AbortSignal,
	maxBytes?: number,
): Promise<TempFileHandle> {
	await ensureTempDir();
	const manifestDir = await mkdtemp(join(getTempDir(), "stream-"));
	const tempFile = await createTempFile(".mkv");
	const sizeController = new AbortController();
	const signal = AbortSignal.any([
		sizeController.signal,
		...(abortSignal ? [abortSignal] : []),
	]);
	const sizeCheck = maxBytes
		? setInterval(() => {
				if (file(tempFile.path).size > maxBytes) {
					sizeController.abort(new Error("Loom imports are limited to 10 GB"));
				}
			}, 250)
		: undefined;
	sizeCheck?.unref();
	const cleanup = async () => {
		await tempFile.cleanup();
		await rm(manifestDir, { force: true, recursive: true }).catch(() => {});
	};

	try {
		const ffmpegHlsCapabilities = await getFfmpegHlsCapabilities();
		const inputPath = await materializeStreamingInput(
			videoUrl,
			manifestDir,
			signal,
		);
		const durationSeconds =
			await estimateMaterializedStreamingDurationSeconds(manifestDir);
		const downloadTimeoutMs = getStreamingDownloadTimeoutMs(durationSeconds);

		await runFfmpegCommand(
			buildStreamingDownloadFfmpegArgs(
				inputPath,
				tempFile.path,
				ffmpegHlsCapabilities,
			),
			downloadTimeoutMs,
			signal,
		);
		if (maxBytes && file(tempFile.path).size > maxBytes) {
			throw new Error("Loom imports are limited to 10 GB");
		}

		if (file(tempFile.path).size === 0) {
			throw new Error("Streaming download produced empty file");
		}

		return {
			path: tempFile.path,
			cleanup,
		};
	} catch (err) {
		await cleanup();
		if (sizeController.signal.aborted) throw sizeController.signal.reason;
		throw err;
	} finally {
		if (sizeCheck) clearInterval(sizeCheck);
	}
}

export async function downloadVideoToTemp(
	videoUrl: string,
	inputExtension?: string,
	abortSignal?: AbortSignal,
	maxBytes?: number,
): Promise<TempFileHandle> {
	if (isStreamingUrl(videoUrl)) {
		return await downloadStreamingVideoToTemp(videoUrl, abortSignal, maxBytes);
	}

	const local = await materializeMedia(videoUrl, abortSignal);
	if (local) {
		if (maxBytes && file(local.path).size > maxBytes) {
			throw new Error("Loom imports are limited to 10 GB");
		}
		return { path: local.path, cleanup: async () => {} };
	}

	const tempFile = await createTempFile(
		normalizeVideoInputExtension(inputExtension),
	);

	try {
		const timeoutSignal = AbortSignal.timeout(
			maxBytes === undefined ? DOWNLOAD_TIMEOUT_MS : MAX_DOWNLOAD_TIMEOUT_MS,
		);
		const combinedSignal = abortSignal
			? AbortSignal.any([abortSignal, timeoutSignal])
			: timeoutSignal;

		const parallel = parallelDownloadOptionsFromEnv();
		if (parallel.concurrency > 1 && maxBytes === undefined) {
			await downloadUrlToPathParallel(videoUrl, tempFile.path, {
				...parallel,
				signal: combinedSignal,
				maxBytes: MAX_SOURCE_DOWNLOAD_BYTES,
				fetchImpl: createGuardedMediaFetch(videoUrl, { fetchImpl: fetch }),
			});
			if (file(tempFile.path).size === 0) {
				throw new Error("Downloaded video is empty");
			}
			await assertMediaFileContent(tempFile.path);
			return tempFile;
		}

		const response = await fetchMedia(videoUrl, {
			signal: combinedSignal,
		});

		if (!response.ok) {
			const errorBody = await response.text().catch(() => "");
			throw new Error(
				`Failed to download video: ${response.status} ${response.statusText}; ${redactUrlQueries(errorBody).slice(0, 300)}`,
			);
		}

		if (!response.body) {
			throw new Error("No response body");
		}
		const byteLimit = maxBytes ?? MAX_SOURCE_DOWNLOAD_BYTES;
		const tooLarge = () =>
			maxBytes
				? new Error("Loom imports are limited to 10 GB")
				: new DownloadTooLargeError(byteLimit);
		if (Number(response.headers.get("content-length")) > byteLimit) {
			await response.body.cancel();
			throw tooLarge();
		}

		const reader = response.body.getReader();
		const writer = file(tempFile.path).writer();
		let downloadedBytes = 0;
		let writerEnded = false;
		try {
			while (true) {
				const { done, value } = await reader.read();
				if (done) break;
				downloadedBytes += value.byteLength;
				if (downloadedBytes > byteLimit) throw tooLarge();
				writer.write(value);
			}
			writerEnded = true;
			await writer.end();
		} finally {
			await reader.cancel().catch(() => {});
			reader.releaseLock();
			if (!writerEnded) await Promise.resolve(writer.end()).catch(() => {});
		}

		if (file(tempFile.path).size === 0) {
			throw new Error("Downloaded video is empty");
		}
		await assertMediaFileContent(tempFile.path);

		return tempFile;
	} catch (err) {
		await tempFile.cleanup();
		throw err;
	}
}

function needsVideoTranscode(
	metadata: VideoMetadata,
	options: VideoProcessingOptions,
	sourceH264Level: number | null,
): boolean {
	const maxWidth = options.maxWidth ?? DEFAULT_OPTIONS.maxWidth;
	const maxHeight = options.maxHeight ?? DEFAULT_OPTIONS.maxHeight;
	return (
		metadata.width > maxWidth ||
		metadata.height > maxHeight ||
		metadata.videoCodec !== "h264" ||
		(sourceH264Level !== null &&
			sourceH264Level > pickMobileSafeH264Level(metadata, options).value)
	);
}

// The probe names only the audio codecs it knows. A track in any other codec
// (ALAC, DTS and the like) still reports its channels, so the track itself
// says whether there is audio.
export function sourceHasAudio(
	metadata: Pick<VideoMetadata, "audioCodec" | "audioChannels">,
): boolean {
	return Boolean(metadata.audioCodec) || metadata.audioChannels !== null;
}

function needsAudioTranscode(metadata: VideoMetadata): boolean {
	return sourceHasAudio(metadata) && metadata.audioCodec !== "aac";
}

// With the frame size known, a short clip gets a deadline sized to its work
// instead of the full base: ten minutes to start, then half a second for every
// megapixel of every frame, counted at 60 frames a second because the probed
// rate of a variable frame rate source can be far too low.
function shortClipTimeoutMs(
	durationSeconds: number,
	frame: { width: number; height: number },
): number {
	const megapixels = (frame.width * frame.height) / 1_000_000;
	if (!Number.isFinite(megapixels) || megapixels <= 0) {
		return Number.POSITIVE_INFINITY;
	}
	return (
		SHORT_CLIP_START_ALLOWANCE_MS +
		Math.ceil(
			durationSeconds *
				SHORT_CLIP_FRAMES_PER_SECOND *
				megapixels *
				SHORT_CLIP_MS_PER_MEGAPIXEL_FRAME,
		)
	);
}

export function getProcessTimeoutMs(
	durationSeconds: number,
	baseTimeoutMs: number,
	frame?: { width: number; height: number },
): number {
	if (!Number.isFinite(durationSeconds) || durationSeconds <= 0) {
		return baseTimeoutMs;
	}

	return Math.min(
		MAX_PROCESS_TIMEOUT_MS,
		Math.max(
			frame
				? Math.min(baseTimeoutMs, shortClipTimeoutMs(durationSeconds, frame))
				: baseTimeoutMs,
			Math.ceil(durationSeconds * PROCESS_TIMEOUT_PER_SECOND_MS),
		),
	);
}

export async function repairContainer(
	inputPath: string,
	abortSignal?: AbortSignal,
): Promise<TempFileHandle> {
	const repairedFile = await createTempFile(".mkv");

	try {
		await runFfmpegCommand(
			[
				"ffmpeg",
				"-threads",
				"2",
				"-err_detect",
				"ignore_err",
				"-fflags",
				"+genpts+igndts",
				"-i",
				inputPath,
				"-c",
				"copy",
				"-y",
				repairedFile.path,
			],
			REPAIR_TIMEOUT_MS,
			abortSignal,
		);

		if (file(repairedFile.path).size === 0) {
			throw new Error("Container repair produced empty file");
		}

		return repairedFile;
	} catch (err) {
		await repairedFile.cleanup();
		throw err;
	}
}

function buildExtraInputFlags(flags: ResilientInputFlags): string[] {
	const args: string[] = [];

	if (flags.errDetectIgnoreErr) {
		args.push("-err_detect", "ignore_err");
	}

	const fflags: string[] = [];
	if (flags.genPts) fflags.push("+genpts");
	if (flags.discardCorrupt) fflags.push("+discardcorrupt");
	if (fflags.length > 0) {
		args.push("-fflags", fflags.join(""));
	}

	return args;
}

function buildExtraOutputFlags(flags: ResilientInputFlags): string[] {
	if (flags.maxMuxingQueueSize) {
		return ["-max_muxing_queue_size", flags.maxMuxingQueueSize.toString()];
	}
	return [];
}

type H264Level = {
	value: number;
	ffmpegValue: string;
};

function getTargetVideoDimensions(
	metadata: VideoMetadata,
	options: VideoProcessingOptions,
) {
	const maxWidth = options.maxWidth ?? DEFAULT_OPTIONS.maxWidth;
	const maxHeight = options.maxHeight ?? DEFAULT_OPTIONS.maxHeight;

	return {
		width: Math.min(metadata.width, maxWidth),
		height: Math.min(metadata.height, maxHeight),
	};
}

export function pickMobileSafeH264Level(
	metadata: VideoMetadata,
	options: VideoProcessingOptions = {},
): H264Level {
	const { width, height } = getTargetVideoDimensions(metadata, options);

	if (width <= MAX_LEVEL_4_2_WIDTH && height <= MAX_LEVEL_4_2_HEIGHT) {
		return { value: 42, ffmpegValue: "4.2" };
	}

	if (width <= MAX_LEVEL_5_1_WIDTH && height <= MAX_LEVEL_5_1_HEIGHT) {
		return { value: 51, ffmpegValue: "5.1" };
	}

	return { value: 52, ffmpegValue: "5.2" };
}

async function probeVideoStreamEntries(
	inputPath: string,
	showEntries: string,
	abortSignal?: AbortSignal,
	keyed = false,
	stream = "v:0",
): Promise<string | null> {
	const proc = registerSubprocess(
		spawn({
			cmd: [
				"ffprobe",
				"-v",
				"error",
				"-select_streams",
				stream,
				"-show_entries",
				showEntries,
				"-of",
				`default=noprint_wrappers=1:nokey=${keyed ? 0 : 1}`,
				inputPath,
			],
			stdout: "pipe",
			stderr: "pipe",
		}),
	);
	let abortCleanup: (() => void) | undefined;
	if (abortSignal) {
		abortCleanup = () => {
			void terminateProcess(proc);
		};
		abortSignal.addEventListener("abort", abortCleanup, { once: true });
	}

	try {
		const stdoutPromise = readStreamWithLimit(
			proc.stdout as ReadableStream<Uint8Array>,
			1024,
		);
		const stderrPromise = readStreamWithLimit(
			proc.stderr as ReadableStream<Uint8Array>,
			2048,
		);

		const [stdout] = await withTimeout(
			Promise.all([stdoutPromise, stderrPromise, proc.exited]),
			PROBE_H264_LEVEL_TIMEOUT_MS,
			() => terminateProcess(proc),
		);
		const exitCode = await proc.exited;
		if (exitCode !== 0) return null;
		return stdout.trim();
	} catch {
		return null;
	} finally {
		if (abortCleanup) {
			abortSignal?.removeEventListener("abort", abortCleanup);
		}
		await terminateProcess(proc);
	}
}

async function probeH264Level(
	inputPath: string,
	abortSignal?: AbortSignal,
): Promise<number | null> {
	const stdout = await probeVideoStreamEntries(
		inputPath,
		"stream=level",
		abortSignal,
	);
	if (stdout === null) return null;
	const rawLevel = stdout.split(/\s+/)[0] ?? "";
	const level = Number.parseInt(rawLevel, 10);
	return Number.isFinite(level) && level > 0 ? level : null;
}

// Safari, phones and Firefox on Windows play H.264 through hardware decoders that only take 8-bit 4:2:0.
const BROWSER_H264_PIXEL_FORMATS = new Set(["yuv420p", "yuvj420p"]);

async function probeH264PixelFormat(
	inputPath: string,
	abortSignal?: AbortSignal,
): Promise<string | null> {
	const stdout = await probeVideoStreamEntries(
		inputPath,
		"stream=pix_fmt",
		abortSignal,
	);
	return stdout?.split(/\s+/)[0] || null;
}

export async function probeVideoRotation(
	inputPath: string,
	abortSignal?: AbortSignal,
): Promise<number | null> {
	const stdout = await probeVideoStreamEntries(
		inputPath,
		"stream_side_data=rotation",
		abortSignal,
	);
	if (stdout === null) return null;
	const rawRotation = stdout.split(/\s+/)[0] ?? "";
	if (rawRotation === "") return 0;
	const rotation = Number.parseFloat(rawRotation);
	return Number.isFinite(rotation) ? rotation : null;
}

export interface VideoSourceTraits {
	rotation: number | null;
	hdr: HdrTransfer | null;
	hdrColor?: HdrColor;
}

interface ProbedSourceTraits extends VideoSourceTraits {
	unconvertibleDolbyVision: boolean;
}

async function readVideoSourceTraits(
	inputPath: string,
	abortSignal?: AbortSignal,
): Promise<ProbedSourceTraits | null> {
	const stdout = await probeVideoStreamEntries(
		inputPath,
		"stream=color_transfer,color_primaries,color_space:stream_side_data=rotation,dv_profile",
		abortSignal,
		true,
	);
	if (stdout === null) return null;
	const value = (key: string) =>
		stdout.match(new RegExp(`^${key}=(.*)$`, "m"))?.[1]?.trim() ?? null;
	const rawRotation = value("rotation");
	const rotation = rawRotation === null ? 0 : Number.parseFloat(rawRotation);
	const hdr = hdrTransferFrom(value("color_transfer"));
	return {
		rotation: Number.isFinite(rotation) ? rotation : null,
		hdr,
		...(hdr === null
			? {}
			: {
					hdrColor: {
						primaries: value("color_primaries"),
						matrix: value("color_space"),
					},
				}),
		// Dolby Vision profile 5 has no HDR10 or HLG picture underneath: its
		// pixels only make sense through Dolby's own metadata, whatever the
		// stream's colour tags say.
		unconvertibleDolbyVision: value("dv_profile") === "5",
	};
}

const HLS_COPY_AUDIO_SAMPLE_RATES = new Set(["44100", "48000"]);
const HLS_COPY_AUDIO_MAX_BITRATE = HLS_LADDER_COPIED_AUDIO_MAX_KBPS * 1000;

// Whether the source's first audio track can go into an HLS audio rendition as
// it is. The playlists name that rendition AAC-LC with two channels, so only
// stereo AAC-LC qualifies, at a common rate and no more than the bitrate the
// playlists allow for. Anything else, or a probe that fails, is encoded.
export async function sourceAudioCopiesToHls(
	inputPath: string,
	abortSignal?: AbortSignal,
): Promise<boolean> {
	const stdout = await probeVideoStreamEntries(
		inputPath,
		"stream=codec_name,profile,channels,sample_rate,bit_rate",
		abortSignal,
		true,
		"a:0",
	);
	if (stdout === null) return false;
	const value = (key: string) =>
		stdout.match(new RegExp(`^${key}=(.*)$`, "m"))?.[1]?.trim() ?? null;
	const bitrate = Number(value("bit_rate"));
	return (
		value("codec_name") === "aac" &&
		value("profile") === "LC" &&
		value("channels") === "2" &&
		HLS_COPY_AUDIO_SAMPLE_RATES.has(value("sample_rate") ?? "") &&
		Number.isFinite(bitrate) &&
		bitrate > 0 &&
		bitrate <= HLS_COPY_AUDIO_MAX_BITRATE
	);
}

// One ffprobe for the two things that decide how a source is decoded: a
// rotated source cannot be decoded on the GPU, and an HDR source has to be
// converted to standard range on the CPU.
export async function probeVideoSourceTraits(
	inputPath: string,
	abortSignal?: AbortSignal,
): Promise<VideoSourceTraits> {
	const probed = await readVideoSourceTraits(inputPath, abortSignal);
	if (probed === null) return { rotation: null, hdr: null };
	const { unconvertibleDolbyVision: _, ...traits } = probed;
	return traits;
}

// The traits an encode is planned from. Guessing standard range for a source
// that could not be probed turns an HDR upload into a grey, flat video that
// looks like a finished job, so the encode stops instead.
export async function requireVideoSourceTraits(
	inputPath: string,
	abortSignal?: AbortSignal,
): Promise<VideoSourceTraits> {
	for (let attempt = 0; attempt < 2; attempt++) {
		const probed = await readVideoSourceTraits(inputPath, abortSignal);
		abortSignal?.throwIfAborted();
		if (probed === null) continue;
		const { unconvertibleDolbyVision, ...traits } = probed;
		if (unconvertibleDolbyVision) {
			throw new Error(
				"Dolby Vision profile 5 video has no HDR10 or HLG base layer and cannot be converted to standard range",
			);
		}
		return traits;
	}
	throw new Error("Could not read the colour information of the source video");
}

const EIGHT_BIT_PIXEL_FORMATS = new Set([
	"yuv420p",
	"yuvj420p",
	"yuv422p",
	"yuv444p",
	"yuva420p",
]);

// VP8 is always 8-bit standard range, and 8-bit VP9 is what browser and
// extension recordings are, so such a source whose colour tags cannot be
// read is encoded as standard range instead of failing. VP9 at a higher bit
// depth (profile 2) can carry HDR, so it keeps the requirement.
export function colourProbeIsOptional(
	videoCodec: string,
	pixelFormat: string | null,
): boolean {
	if (videoCodec === "vp8") return true;
	return (
		videoCodec === "vp9" &&
		pixelFormat !== null &&
		EIGHT_BIT_PIXEL_FORMATS.has(pixelFormat)
	);
}

async function videoSourceTraitsForEncode(
	inputPath: string,
	videoCodec: string,
	abortSignal?: AbortSignal,
): Promise<VideoSourceTraits> {
	if (videoCodec === "vp8") {
		return await probeVideoSourceTraits(inputPath, abortSignal);
	}
	try {
		return await requireVideoSourceTraits(inputPath, abortSignal);
	} catch (error) {
		abortSignal?.throwIfAborted();
		if (
			videoCodec !== "vp9" ||
			!(error instanceof Error) ||
			!error.message.startsWith("Could not read the colour information") ||
			!colourProbeIsOptional(
				videoCodec,
				await probeH264PixelFormat(inputPath, abortSignal),
			)
		) {
			throw error;
		}
		console.warn(
			"[media-video] Could not read the colour information of an 8-bit VP9 source, encoding it as standard range",
		);
		return { rotation: null, hdr: null };
	}
}

interface ProcessVideoDecisions {
	opts: Required<VideoProcessingOptions>;
	argsInput: Omit<ProcessVideoArgsInput, "outputPath">;
	capcodec: CapcodecOptions | null;
	nvenc: { options: NvencOptions; gpuDecode: boolean } | null;
	videoTranscode: boolean;
	audioTranscode: boolean;
	processTimeoutMs: number;
	maxOutputSeconds: number | null;
	totalDurationUs: number;
}

async function decideProcessVideo(
	inputPath: string,
	metadata: VideoMetadata,
	options: VideoProcessingOptions & { maxOutputSeconds?: number },
	abortSignal?: AbortSignal,
	resilientFlags?: ResilientInputFlags,
): Promise<ProcessVideoDecisions> {
	const definedOptions = Object.fromEntries(
		Object.entries(options).filter(([, value]) => value !== undefined),
	) as VideoProcessingOptions;
	const opts = { ...DEFAULT_OPTIONS, ...definedOptions };

	// Trimmed media is encoded, so that only the visible part is written.
	const trimmed = await holdsHiddenMedia(inputPath, abortSignal);
	const remuxOnly = opts.remuxOnly && !trimmed;
	if (opts.remuxOnly && trimmed) {
		opts.maxWidth = Math.max(opts.maxWidth, metadata.width);
		opts.maxHeight = Math.max(opts.maxHeight, metadata.height);
	}
	const [sourceH264Level, sourcePixelFormat] =
		!remuxOnly && metadata.videoCodec === "h264"
			? await Promise.all([
					probeH264Level(inputPath, abortSignal),
					probeH264PixelFormat(inputPath, abortSignal),
				])
			: [null, null];
	abortSignal?.throwIfAborted();
	const browserPixelFormat =
		sourcePixelFormat === null ||
		BROWSER_H264_PIXEL_FORMATS.has(sourcePixelFormat);
	// 8-bit H.264 is never HDR, so the common source is not probed for it.
	const traits =
		remuxOnly || (metadata.videoCodec === "h264" && browserPixelFormat)
			? null
			: await videoSourceTraitsForEncode(
					inputPath,
					metadata.videoCodec,
					abortSignal,
				);
	abortSignal?.throwIfAborted();
	const hdr = traits?.hdr ?? null;
	const targetH264Level = pickMobileSafeH264Level(metadata, opts);
	const normalizeH264Level =
		!trimmed &&
		opts.normalizeH264Level &&
		metadata.videoCodec === "h264" &&
		browserPixelFormat &&
		sourceH264Level !== null &&
		sourceH264Level > targetH264Level.value &&
		metadata.width <= opts.maxWidth &&
		metadata.height <= opts.maxHeight;
	const videoTranscode = remuxOnly
		? false
		: trimmed ||
			hdr !== null ||
			!browserPixelFormat ||
			needsVideoTranscode(metadata, opts, sourceH264Level);
	// A remux copies audio as it is, but a codec the probe cannot name is not
	// known to fit in an MP4, so that one is still encoded.
	const audioTranscode = remuxOnly
		? sourceHasAudio(metadata) && !metadata.audioCodec
		: needsAudioTranscode(metadata) || (trimmed && sourceHasAudio(metadata));
	const extraInputArgs = resilientFlags
		? buildExtraInputFlags(resilientFlags)
		: [];
	const extraOutputArgs = resilientFlags
		? buildExtraOutputFlags(resilientFlags)
		: [];
	const processTimeoutMs = getProcessTimeoutMs(
		metadata.duration,
		opts.timeoutMs,
		metadata,
	);
	// A damaged source is read with its timestamps rebuilt, which the probe
	// did not see, so a recovery attempt is bounded by its deadline alone.
	const maxOutputSeconds = capOutputSeconds(
		resilientFlags ? null : encodeLengthLimit(metadata),
		options.maxOutputSeconds,
	);
	const capcodec =
		videoTranscode && !normalizeH264Level && hdr === null && !trimmed
			? capcodecOptionsForJob(opts)
			: null;
	const argsInput: Omit<ProcessVideoArgsInput, "outputPath"> = {
		inputPath,
		videoCodec: metadata.videoCodec,
		hasAudio: sourceHasAudio(metadata),
		opts,
		targetH264Level: targetH264Level.ffmpegValue,
		normalizeH264Level,
		videoTranscode,
		audioTranscode,
		extraInputArgs,
		extraOutputArgs,
		sourceWidth: metadata.width,
		sourceHeight: metadata.height,
		hdr,
		hdrColor: traits?.hdrColor,
		maxOutputSeconds,
		// NVENC leaves the CPU free, so decode (and scale) can use every core.
		decodeThreads: decodeThreadsFromEnv(
			"MEDIA_SERVER_PROCESS_DECODE_THREADS",
			selectedVideoEncoder() === "nvenc" ? 0 : 2,
		),
	};
	const nvencOptions =
		videoTranscode && !normalizeH264Level && !capcodec
			? nvencOptionsFromEnv()
			: null;
	const nvenc = nvencOptions
		? {
				options: nvencOptions,
				// Trimmed media is decoded on the CPU, which drops the hidden part.
				gpuDecode:
					hdr === null &&
					!trimmed &&
					canDecodeOnGpu(
						metadata.videoCodec,
						traits
							? traits.rotation
							: await probeVideoRotation(inputPath, abortSignal),
						nvencOptions.gpuDecodeCodecs,
					),
			}
		: null;
	return {
		opts,
		argsInput,
		capcodec,
		nvenc,
		videoTranscode,
		audioTranscode,
		processTimeoutMs,
		maxOutputSeconds,
		totalDurationUs: metadata.duration * 1_000_000,
	};
}

export async function processVideo(
	inputPath: string,
	metadata: VideoMetadata,
	options: VideoProcessingOptions & { maxOutputSeconds?: number } = {},
	onProgress?: ProgressCallback,
	abortSignal?: AbortSignal,
	resilientFlags?: ResilientInputFlags,
): Promise<TempFileHandle> {
	abortSignal?.throwIfAborted();
	const decisions = await decideProcessVideo(
		inputPath,
		metadata,
		options,
		abortSignal,
		resilientFlags,
	);
	abortSignal?.throwIfAborted();
	// Created only once nothing above can throw, so a job cancelled while its
	// source is probed leaves no output path behind.
	const outputTempFile = await createTempFile(".mp4");
	const {
		opts,
		capcodec,
		nvenc,
		audioTranscode,
		processTimeoutMs,
		maxOutputSeconds,
		totalDurationUs,
	} = decisions;
	if (capcodec) {
		try {
			await processVideoWithCapcodec(
				inputPath,
				metadata,
				opts,
				capcodec,
				outputTempFile.path,
				audioTranscode,
				decisions.argsInput.extraInputArgs,
				decisions.argsInput.extraOutputArgs,
				processTimeoutMs,
				maxOutputSeconds,
				onProgress,
				abortSignal,
			);
			abortSignal?.throwIfAborted();
			return outputTempFile;
		} catch (err) {
			await outputTempFile.cleanup();
			abortSignal?.throwIfAborted();
			throw err;
		}
	}
	const argsInput: ProcessVideoArgsInput = {
		...decisions.argsInput,
		outputPath: outputTempFile.path,
	};

	try {
		if (nvenc) {
			try {
				await runTranscodeCommand(
					buildProcessVideoArgs({ ...argsInput, nvenc }),
					outputTempFile.path,
					totalDurationUs,
					processTimeoutMs,
					onProgress,
					abortSignal,
				);
				recordNvencAttempt("process");
				abortSignal?.throwIfAborted();
				return outputTempFile;
			} catch (error) {
				const reason = nvencFallbackReason(
					error,
					abortSignal?.aborted ?? false,
				);
				if (reason === null) throw error;
				recordNvencAttempt("process", reason);
				logNvencFallback({
					job: "process",
					sourceCodec: metadata.videoCodec,
					gpuDecode: nvenc.gpuDecode,
					reason,
				});
			}
		}

		await runTranscodeCommand(
			buildProcessVideoArgs(argsInput),
			outputTempFile.path,
			totalDurationUs,
			processTimeoutMs,
			onProgress,
			abortSignal,
		);
		abortSignal?.throwIfAborted();
		return outputTempFile;
	} catch (err) {
		await outputTempFile.cleanup();
		abortSignal?.throwIfAborted();
		throw err;
	}
}

export interface SpeculativeProcessPlan {
	// Names the first encode processVideo would run for this source, apart
	// from where it reads and writes and any length cap taken from the probe.
	key: string;
	args: string[];
	maxOutputSeconds: number | null;
}

// Plans the encode processVideo would run first, reading the source from
// stdin. Null when that encode is not a plain ffmpeg transcode.
export async function planSpeculativeProcess(
	inputPath: string,
	metadata: VideoMetadata,
	options: VideoProcessingOptions & { maxOutputSeconds?: number },
	outputPath: string,
	abortSignal?: AbortSignal,
): Promise<SpeculativeProcessPlan | null> {
	const decisions = await decideProcessVideo(
		inputPath,
		metadata,
		options,
		abortSignal,
	);
	if (!decisions.videoTranscode || decisions.capcodec) return null;
	const keyArgs = buildProcessVideoArgs({
		...decisions.argsInput,
		inputPath: "<input>",
		outputPath: "<output>",
		maxOutputSeconds: null,
		nvenc: decisions.nvenc,
	});
	return {
		key: createHash("sha256").update(JSON.stringify(keyArgs)).digest("hex"),
		// A part of the recording measures short, so the encode is held only to
		// the length the caller asked for and the job checks the rest.
		args: buildProcessVideoArgs({
			...decisions.argsInput,
			inputPath: "pipe:0",
			outputPath,
			maxOutputSeconds: capOutputSeconds(null, options.maxOutputSeconds),
			nvenc: decisions.nvenc,
		}),
		maxOutputSeconds: decisions.maxOutputSeconds,
	};
}

export interface ProcessVideoArgsInput {
	inputPath: string;
	outputPath: string;
	videoCodec: string;
	hasAudio: boolean;
	opts: Pick<
		Required<VideoProcessingOptions>,
		"maxWidth" | "maxHeight" | "preset" | "crf" | "audioBitrate"
	>;
	targetH264Level: string;
	normalizeH264Level: boolean;
	videoTranscode: boolean;
	audioTranscode: boolean;
	extraInputArgs: string[];
	extraOutputArgs: string[];
	decodeThreads: string;
	sourceWidth?: number;
	sourceHeight?: number;
	hdr?: HdrTransfer | null;
	hdrColor?: HdrColor | null;
	nvenc?: { options: NvencOptions; gpuDecode: boolean } | null;
	maxOutputSeconds?: number | null;
}

export function buildProcessVideoArgs(input: ProcessVideoArgsInput): string[] {
	const { opts, nvenc } = input;
	const hdr = input.hdr ?? null;
	const gpuDecode = Boolean(
		hdr === null && nvenc?.gpuDecode && input.sourceWidth && input.sourceHeight,
	);
	const source = {
		width: input.sourceWidth ?? 0,
		height: input.sourceHeight ?? 0,
	};
	const fitScaleFilter = `scale='min(${opts.maxWidth},iw)':'min(${opts.maxHeight},ih)':force_original_aspect_ratio=decrease,scale=trunc(iw/2)*2:trunc(ih/2)*2`;
	const cpuScaleFilter =
		hdr === null
			? fitScaleFilter
			: `${hdrToSdrFilter(
					hdr,
					source.width > 0 && source.height > 0
						? fitWithinEven(
								source.width,
								source.height,
								opts.maxWidth,
								opts.maxHeight,
							)
						: undefined,
					input.hdrColor,
				)},${fitScaleFilter}`;
	const ffmpegArgs: string[] = [
		"ffmpeg",
		"-threads",
		input.decodeThreads,
		...(gpuDecode
			? buildGpuDecodeInputArgs(
					input.videoCodec,
					source,
					fitWithinEven(
						source.width,
						source.height,
						opts.maxWidth,
						opts.maxHeight,
					),
				)
			: []),
		...input.extraInputArgs,
		// Browser captures change size when the tab resizes. FFmpeg rebuilds the filter graph and scales every frame
		// back to the first size, for NVENC as for libx264. Keeping the first graph instead (-reinit_filter 0) feeds
		// frames of the new size through filters set up for the old one, and h264_nvenc stalls then segfaults.
		"-i",
		input.inputPath,
	];

	// h264_nvenc stalls then segfaults when a frame's size or aspect differs from the first, so browser captures
	// are pinned to the first output size inside the graph. For a capture that never resizes this is a no-op.
	const nvencFixedSize =
		!gpuDecode &&
		hdr === null &&
		source.width > 0 &&
		source.height > 0 &&
		(input.videoCodec === "vp8" || input.videoCodec === "vp9")
			? fitWithinEven(
					source.width,
					source.height,
					opts.maxWidth,
					opts.maxHeight,
				)
			: null;
	const nvencScaleFilter = nvencFixedSize
		? `${cpuScaleFilter},scale=${nvencFixedSize.width}:${nvencFixedSize.height},setsar=1`
		: cpuScaleFilter;

	if (input.normalizeH264Level) {
		ffmpegArgs.push(
			"-c:v",
			"copy",
			"-bsf:v",
			`h264_metadata=level=${input.targetH264Level}`,
		);
	} else if (input.videoTranscode) {
		if (nvenc) {
			ffmpegArgs.push(
				...buildNvencEncodeArgs(nvenc.options, opts.crf),
				...(gpuDecode
					? ["-vf", GPU_DECODE_FORMAT_FILTER]
					: ["-vf", nvencScaleFilter, "-pix_fmt", "yuv420p"]),
			);
		} else {
			ffmpegArgs.push(
				"-c:v",
				"libx264",
				"-preset",
				opts.preset,
				"-crf",
				opts.crf.toString(),
				"-vf",
				cpuScaleFilter,
				"-pix_fmt",
				"yuv420p",
			);
		}
		if (nvenc) {
			// h264_nvenc refuses to open when the nominal frame rate exceeds the level (browser WebM often reports 1000 fps); libx264 only writes it into the SPS, so tag it the same way.
			ffmpegArgs.push("-bsf:v", `h264_metadata=level=${input.targetH264Level}`);
		} else {
			ffmpegArgs.push("-level:v", input.targetH264Level);
		}
		if (hdr !== null) ffmpegArgs.push(...SDR_COLOR_ARGS);
		if (input.videoCodec === "vp8" || input.videoCodec === "vp9") {
			// Reordered B-frames can make MP4 duration exclude the tail of sparse browser captures.
			ffmpegArgs.push("-bf", "0");
		}
	} else {
		ffmpegArgs.push("-c:v", "copy");
	}

	if (input.hasAudio) {
		if (input.audioTranscode) {
			ffmpegArgs.push("-c:a", "aac", "-b:a", opts.audioBitrate);
		} else {
			ffmpegArgs.push("-c:a", "copy");
		}
	} else {
		ffmpegArgs.push("-an");
	}

	ffmpegArgs.push(
		...outputLengthCapArgs(input.maxOutputSeconds),
		"-movflags",
		"+faststart",
		...input.extraOutputArgs,
		"-progress",
		"pipe:2",
		"-y",
		input.outputPath,
	);
	return ffmpegArgs;
}

export async function runTranscodeCommand(
	ffmpegArgs: string[],
	outputPath: string,
	totalDurationUs: number,
	processTimeoutMs: number,
	onProgress?: ProgressCallback,
	abortSignal?: AbortSignal,
	stallWindows?: EncodeStallWindows,
	stdin?: ReadableStream<Uint8Array>,
): Promise<void> {
	if (abortSignal?.aborted) throw new Error("Video processing was cancelled");
	const proc = registerSubprocess(
		spawn({
			cmd: ffmpegArgs,
			stdout: "pipe",
			stderr: "pipe",
			...(stdin ? { stdin } : {}),
		}),
	);
	let abortCleanup: (() => void) | undefined;
	if (abortSignal) {
		abortCleanup = () => {
			void terminateProcess(proc);
		};
		abortSignal.addEventListener("abort", abortCleanup, { once: true });
	}

	const stderrLines: string[] = [];
	const maxStderrLines = 50;
	const errorLines: string[] = [];
	const progressWatch = watchEncodeProgress(outputPath, stallWindows);
	let stallError: unknown;
	progressWatch.stalled.catch((error: unknown) => {
		stallError = error;
		void terminateProcess(proc);
	});

	try {
		await withTimeout(
			(async () => {
				void drainStream(proc.stdout as ReadableStream<Uint8Array>);

				const stderrReader = (
					proc.stderr as ReadableStream<Uint8Array>
				).getReader();
				const decoder = new TextDecoder();
				let stderrBuffer = "";

				try {
					while (true) {
						const { done, value } = await stderrReader.read();
						if (done) break;

						stderrBuffer += decoder.decode(value, { stream: true });
						const lines = stderrBuffer.split("\n");
						stderrBuffer = lines.pop() ?? "";

						for (const line of lines) {
							stderrLines.push(line);
							if (stderrLines.length > maxStderrLines) {
								stderrLines.shift();
							}
							collectFfmpegErrorLine(errorLines, line);
							progressWatch.observe(line);
							const progress = parseProgressFromStderr(line, totalDurationUs);
							if (progress !== null && onProgress) {
								onProgress(progress, `Encoding: ${Math.round(progress)}%`);
							}
						}
					}
				} finally {
					stderrReader.releaseLock();
				}

				const exitCode = await proc.exited;
				if (exitCode !== 0) {
					throw new FfmpegExitError(
						`FFmpeg exited with code ${exitCode}. Last stderr: ${stderrLines.slice(-10).join(" | ")}`,
						errorLines,
					);
				}

				const outputSize = await file(outputPath).size;
				if (outputSize === 0) {
					throw new Error("FFmpeg produced empty output file");
				}
			})(),
			processTimeoutMs,
			() => terminateProcess(proc),
		);
	} catch (error) {
		throw stallError ?? error;
	} finally {
		progressWatch.stop();
		if (abortCleanup) {
			abortSignal?.removeEventListener("abort", abortCleanup);
		}
		await terminateProcess(proc);
	}
}

async function processVideoWithCapcodec(
	inputPath: string,
	metadata: VideoMetadata,
	opts: Required<VideoProcessingOptions>,
	capcodec: CapcodecOptions,
	outputPath: string,
	audioTranscode: boolean,
	extraInputArgs: string[],
	extraOutputArgs: string[],
	processTimeoutMs: number,
	maxOutputSeconds: number | null,
	onProgress?: ProgressCallback,
	abortSignal?: AbortSignal,
): Promise<void> {
	const videoOnly = await createTempFile(".fmp4");
	const controller = new AbortController();
	const forwardAbort = () => controller.abort();
	abortSignal?.addEventListener("abort", forwardAbort, { once: true });
	const startedAt = performance.now();
	const encodePromise = encodeVideoWithCapcodec({
		inputPath,
		outputPath: videoOnly.path,
		width: metadata.width,
		height: metadata.height,
		fps: metadata.fps,
		maxWidth: opts.maxWidth,
		maxHeight: opts.maxHeight,
		extraInputArgs,
		maxOutputSeconds,
		options: capcodec,
		totalDurationUs: metadata.duration * 1_000_000,
		onProgress,
		abortSignal: controller.signal,
	});
	try {
		await withTimeout(encodePromise, processTimeoutMs, async () => {
			controller.abort();
			await encodePromise.catch(() => undefined);
		});
		const muxArgs = [
			"ffmpeg",
			"-hide_banner",
			"-nostdin",
			"-i",
			videoOnly.path,
		];
		if (sourceHasAudio(metadata)) {
			muxArgs.push(
				...extraInputArgs,
				"-i",
				inputPath,
				"-map",
				"0:v:0",
				"-map",
				"1:a:0",
				"-c:v",
				"copy",
			);
			if (audioTranscode) {
				muxArgs.push("-c:a", "aac", "-b:a", opts.audioBitrate);
			} else {
				muxArgs.push("-c:a", "copy");
			}
		} else {
			muxArgs.push("-map", "0:v:0", "-c:v", "copy", "-an");
		}
		muxArgs.push(
			...outputLengthCapArgs(maxOutputSeconds),
			"-movflags",
			"+faststart",
			...extraOutputArgs,
			"-y",
			outputPath,
		);
		await runFfmpegCommand(
			muxArgs,
			remainingTimeoutMs(processTimeoutMs, performance.now() - startedAt),
			abortSignal,
		);
		if ((await file(outputPath).size) === 0) {
			throw new Error("capcodec mux produced an empty output file");
		}
	} finally {
		abortSignal?.removeEventListener("abort", forwardAbort);
		await videoOnly.cleanup();
	}
}

function getThumbnailTimestamp(
	duration: number,
	requestedTimestamp: number,
): number {
	if (!Number.isFinite(duration) || duration <= 0) {
		return Math.max(0, requestedTimestamp);
	}

	const timestamp =
		requestedTimestamp <= 0 ? Math.min(duration / 4, 1) : requestedTimestamp;
	return Math.min(Math.max(0, timestamp), Math.max(0, duration - 0.1));
}

class EmptyThumbnailError extends Error {}

export async function generateThumbnail(
	inputPath: string,
	duration: number,
	options: ThumbnailOptions = {},
	abortSignal?: AbortSignal,
): Promise<Uint8Array> {
	abortSignal?.throwIfAborted();
	const opts = { ...DEFAULT_THUMBNAIL_OPTIONS, ...options };
	const timestamp = getThumbnailTimestamp(duration, opts.timestamp);
	const deadline = performance.now() + THUMBNAIL_TIMEOUT_MS;
	try {
		return await generateThumbnailFrame(
			inputPath,
			opts,
			timestamp,
			THUMBNAIL_TIMEOUT_MS,
			abortSignal,
		);
	} catch (error) {
		abortSignal?.throwIfAborted();
		const remainingMs = deadline - performance.now();
		if (
			!(error instanceof EmptyThumbnailError) ||
			!isAbsolute(normalizeLocalPath(inputPath)) ||
			timestamp <= 0 ||
			remainingMs <= 0
		) {
			throw error;
		}
		return await generateThumbnailFrame(
			inputPath,
			opts,
			0,
			remainingMs,
			abortSignal,
			true,
		);
	}
}

async function generateThumbnailFrame(
	inputPath: string,
	opts: Required<ThumbnailOptions>,
	timestamp: number,
	timeoutMs: number,
	abortSignal?: AbortSignal,
	localOnly = false,
): Promise<Uint8Array> {
	abortSignal?.throwIfAborted();
	const qualityValue = Math.max(
		2,
		Math.min(31, Math.round(31 - (opts.quality / 100) * 29)),
	);
	const ffmpegArgs = [
		"ffmpeg",
		...(localOnly ? ["-protocol_whitelist", "file,pipe"] : []),
		"-ss",
		timestamp.toString(),
		"-i",
		inputPath,
		"-vframes",
		"1",
		"-vf",
		`scale='min(${opts.width},iw)':'min(${opts.height},ih)':force_original_aspect_ratio=decrease`,
		"-q:v",
		qualityValue.toString(),
		"-f",
		"image2",
		"pipe:1",
	];
	const proc = registerSubprocess(
		spawn({
			cmd: ffmpegArgs,
			stdout: "pipe",
			stderr: "pipe",
		}),
	);
	let termination: Promise<void> | undefined;
	const stop = () => {
		termination ??= terminateProcess(proc);
		return termination;
	};
	const abort = () => {
		void stop();
	};
	abortSignal?.addEventListener("abort", abort, { once: true });

	try {
		abortSignal?.throwIfAborted();
		return await withTimeout(
			(async () => {
				const chunks: Uint8Array[] = [];
				let totalBytes = 0;
				const [, , exitCode] = await Promise.all([
					(async () => {
						const reader = (
							proc.stdout as ReadableStream<Uint8Array>
						).getReader();
						try {
							while (true) {
								const { done, value } = await reader.read();
								if (done) break;
								chunks.push(value);
								totalBytes += value.length;
							}
						} finally {
							reader.releaseLock();
						}
					})(),
					readStreamWithLimit(
						proc.stderr as ReadableStream<Uint8Array>,
						MAX_STDERR_BYTES,
					),
					proc.exited,
				]);
				abortSignal?.throwIfAborted();

				if (totalBytes === 0) {
					throw new EmptyThumbnailError(
						exitCode === 0
							? "FFmpeg produced empty thumbnail"
							: `FFmpeg thumbnail exited with code ${exitCode}`,
					);
				}
				if (exitCode !== 0) {
					throw new Error(`FFmpeg thumbnail exited with code ${exitCode}`);
				}

				const output = new Uint8Array(totalBytes);
				let offset = 0;
				for (const chunk of chunks) {
					output.set(chunk, offset);
					offset += chunk.length;
				}

				return output;
			})(),
			timeoutMs,
			stop,
		);
	} catch (error) {
		abortSignal?.throwIfAborted();
		throw error;
	} finally {
		abortSignal?.removeEventListener("abort", abort);
		await stop();
	}
}

function getPreviewGifOptions(
	options: PreviewGifOptions,
): Required<PreviewGifOptions> {
	const definedOptions = Object.fromEntries(
		Object.entries(options).filter(([, value]) => value !== undefined),
	) as PreviewGifOptions;
	const opts = { ...DEFAULT_PREVIEW_GIF_OPTIONS, ...definedOptions };

	return {
		startTime: Math.max(0, opts.startTime),
		duration: Math.min(
			DEFAULT_PREVIEW_GIF_OPTIONS.duration,
			Math.max(0.5, opts.duration),
		),
		fps: Math.round(
			Math.min(DEFAULT_PREVIEW_GIF_OPTIONS.fps, Math.max(1, opts.fps)),
		),
		maxDimension: Math.round(
			Math.min(
				DEFAULT_PREVIEW_GIF_OPTIONS.maxDimension,
				Math.max(120, opts.maxDimension),
			),
		),
		colors: Math.round(
			Math.min(DEFAULT_PREVIEW_GIF_OPTIONS.colors, Math.max(2, opts.colors)),
		),
		maxBytes: Math.round(Math.max(1, opts.maxBytes)),
		timeoutMs: Math.round(Math.max(5_000, opts.timeoutMs)),
	};
}

function getPreviewGifStartTime(
	videoDuration: number,
	requestedStartTime: number,
	previewDuration: number,
): number {
	if (!Number.isFinite(videoDuration) || videoDuration <= 0) {
		return Math.max(0, requestedStartTime);
	}

	return Math.min(
		Math.max(0, requestedStartTime),
		Math.max(0, videoDuration - previewDuration),
	);
}

function getPreviewGifDuration(
	videoDuration: number,
	startTime: number,
	requestedDuration: number,
): number {
	if (!Number.isFinite(videoDuration) || videoDuration <= 0) {
		return requestedDuration;
	}

	return Math.max(0.5, Math.min(requestedDuration, videoDuration - startTime));
}

function getPreviewGifAttempts(
	duration: number,
	opts: Required<PreviewGifOptions>,
): PreviewGifAttempt[] {
	const startTime = getPreviewGifStartTime(
		duration,
		opts.startTime,
		opts.duration,
	);
	const previewDuration = getPreviewGifDuration(
		duration,
		startTime,
		opts.duration,
	);

	return [
		{
			startTime,
			duration: previewDuration,
			fps: opts.fps,
			maxDimension: opts.maxDimension,
			colors: opts.colors,
			timeoutMs: opts.timeoutMs,
		},
		{
			startTime,
			duration: Math.min(3, previewDuration),
			fps: Math.min(6, opts.fps),
			maxDimension: Math.min(360, opts.maxDimension),
			colors: Math.min(32, opts.colors),
			timeoutMs: opts.timeoutMs,
		},
		{
			startTime,
			duration: Math.min(2, previewDuration),
			fps: Math.min(5, opts.fps),
			maxDimension: Math.min(320, opts.maxDimension),
			colors: Math.min(24, opts.colors),
			timeoutMs: opts.timeoutMs,
		},
		{
			startTime,
			duration: Math.min(1.5, previewDuration),
			fps: Math.min(4, opts.fps),
			maxDimension: Math.min(240, opts.maxDimension),
			colors: Math.min(16, opts.colors),
			timeoutMs: opts.timeoutMs,
		},
	];
}

function getPreviewGifFilter(attempt: PreviewGifAttempt): string {
	return `fps=${attempt.fps},scale='min(${attempt.maxDimension},iw)':'min(${attempt.maxDimension},ih)':force_original_aspect_ratio=decrease,scale=trunc(iw/2)*2:trunc(ih/2)*2,split[s0][s1];[s0]palettegen=stats_mode=diff:max_colors=${attempt.colors}[p];[s1][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle`;
}

async function runPreviewGifAttempt(
	inputPath: string,
	outputPath: string,
	attempt: PreviewGifAttempt,
	abortSignal?: AbortSignal,
): Promise<void> {
	if (abortSignal?.aborted) {
		throw new Error("Preview GIF generation aborted");
	}

	await runFfmpegCommand(
		[
			"ffmpeg",
			"-threads",
			"1",
			"-ss",
			attempt.startTime.toString(),
			"-t",
			attempt.duration.toString(),
			// Untagged video defaults to BT.601 in FFmpeg but plays as BT.709 in
			// browsers. These only apply when the input carries no colour tags.
			"-colorspace",
			"bt709",
			"-color_range",
			"tv",
			"-i",
			inputPath,
			"-an",
			"-filter_complex",
			getPreviewGifFilter(attempt),
			"-loop",
			"0",
			"-f",
			"gif",
			"-y",
			outputPath,
		],
		attempt.timeoutMs,
		abortSignal,
	);
}

export async function generatePreviewGif(
	inputPath: string,
	duration: number,
	options: PreviewGifOptions = {},
	abortSignal?: AbortSignal,
): Promise<TempFileHandle> {
	const opts = getPreviewGifOptions(options);
	const attempts = getPreviewGifAttempts(duration, opts);
	let lastError: unknown;

	for (const [index, attempt] of attempts.entries()) {
		if (abortSignal?.aborted) {
			throw new Error("Preview GIF generation aborted");
		}

		const outputTempFile = await createTempFile(".gif");

		try {
			await runPreviewGifAttempt(
				inputPath,
				outputTempFile.path,
				attempt,
				abortSignal,
			);

			const outputSize = await file(outputTempFile.path).size;
			if (outputSize === 0) {
				throw new Error("FFmpeg produced empty preview GIF");
			}

			if (outputSize <= opts.maxBytes) {
				return outputTempFile;
			}

			throw new Error(
				`Preview GIF exceeds size budget: ${outputSize} bytes > ${opts.maxBytes} bytes`,
			);
		} catch (err) {
			await outputTempFile.cleanup();
			if (abortSignal?.aborted) {
				throw err instanceof Error
					? err
					: new Error("Preview GIF generation aborted");
			}
			lastError = err;
			if (index === attempts.length - 1) {
				throw err;
			}
		}
	}

	throw lastError instanceof Error
		? lastError
		: new Error("Preview GIF generation failed");
}

type RecordingUploadAttempt = {
	userId: string;
	videoId: string;
	generation: string;
	attemptId: string;
	outputKey: string;
};

function isAttemptOutput(
	url: string,
	attempt: RecordingUploadAttempt,
): boolean {
	const { userId, videoId, generation, attemptId, outputKey } = attempt;
	if (
		![userId, videoId, generation, attemptId].every((id) =>
			/^[a-zA-Z0-9_-]{1,64}$/.test(id),
		)
	)
		return false;
	const expected = `${userId}/${videoId}/.recording/outputs/${generation}/${attemptId}.mp4`;
	return (
		outputKey === expected && new URL(url).pathname.endsWith(`/${expected}`)
	);
}

function isUnsupportedIfNoneMatchResponse(
	status: number,
	body: string,
): boolean {
	return (
		status === 501 &&
		/<Code>\s*NotImplemented\s*<\/Code>/i.test(body) &&
		/<Header>\s*If-None-Match\s*<\/Header>/i.test(body)
	);
}

function isRetryableUploadStatus(status: number): boolean {
	return (
		status === 408 ||
		status === 425 ||
		status === 429 ||
		status === 500 ||
		status === 502 ||
		status === 503 ||
		status === 504
	);
}

function isGoogleDriveResumableUrl(url: string): boolean {
	const parsed = new URL(url);
	return (
		(parsed.hostname === "googleapis.com" ||
			parsed.hostname.endsWith(".googleapis.com")) &&
		parsed.pathname.startsWith("/upload/drive/")
	);
}

function strongUploadIdentity(value: unknown): string | undefined {
	return typeof value === "string" &&
		value.length <= 1_024 &&
		/^"[\x21\x23-\x7E\x80-\xFF]+"$/.test(value)
		? value
		: undefined;
}

async function readUploadReceipt(
	response: Response,
	url: string,
	contentLength: number,
): Promise<StorageUploadReceipt> {
	if (!isGoogleDriveResumableUrl(url)) {
		await response.body?.cancel().catch(() => {});
		return {
			objectIdentity: strongUploadIdentity(response.headers.get("etag")),
		};
	}
	const body = response.body
		? await readStreamWithLimit(response.body, MAX_STDERR_BYTES).catch(() => "")
		: "";
	let metadata: unknown;
	try {
		metadata = JSON.parse(body);
	} catch {
		return {};
	}
	if (!metadata || typeof metadata !== "object") return {};
	const { id, size, sha256Checksum, headRevisionId } = metadata as Record<
		string,
		unknown
	>;
	if (
		typeof id !== "string" ||
		!/^[a-zA-Z0-9_-]{1,200}$/.test(id) ||
		typeof sha256Checksum !== "string" ||
		!/^[a-fA-F0-9]{64}$/.test(sha256Checksum) ||
		typeof headRevisionId !== "string" ||
		!headRevisionId ||
		typeof size !== "string" ||
		!/^\d+$/.test(size) ||
		!Number.isSafeInteger(Number(size)) ||
		Number(size) !== contentLength ||
		contentLength <= 0
	) {
		return {};
	}
	const digest = createHash("sha256")
		.update(JSON.stringify([id, Number(size), sha256Checksum.toLowerCase()]))
		.digest("hex");
	return { objectIdentity: `"cap-drive-content-v1:${digest}"` };
}

function uploadSignal(abortSignal?: AbortSignal) {
	const timeout = AbortSignal.timeout(UPLOAD_TIMEOUT_MS);
	return abortSignal ? AbortSignal.any([abortSignal, timeout]) : timeout;
}

async function uploadWithRetry(
	presignedUrl: string,
	contentType: string,
	contentLength: number,
	bodyFactory: () => Blob | BunFile,
	ifNoneMatch?: "*",
	abortSignal?: AbortSignal,
	recordingAttempt?: RecordingUploadAttempt,
): Promise<StorageUploadReceipt> {
	if (isGoogleDriveResumableUrl(presignedUrl) && contentLength > 0) {
		const response = await uploadDriveResumable(
			presignedUrl,
			bodyFactory(),
			contentType,
			ifNoneMatch,
			abortSignal,
		);
		const receipt = await readUploadReceipt(
			response,
			presignedUrl,
			contentLength,
		);
		abortSignal?.throwIfAborted();
		return receipt;
	}
	let unconditionalRetry = false;

	for (let attempt = 0; ; attempt++) {
		abortSignal?.throwIfAborted();
		let response: Response;

		try {
			const headers: Record<string, string> = {
				"Content-Type": contentType,
				"Content-Length": contentLength.toString(),
			};
			if (ifNoneMatch) headers["If-None-Match"] = ifNoneMatch;

			response = await fetchGuardedMedia(presignedUrl, {
				method: "PUT",
				headers,
				body: bodyFactory(),
				signal: uploadSignal(abortSignal),
			});
		} catch (err) {
			abortSignal?.throwIfAborted();
			const uploadError = err instanceof Error ? err : new Error(String(err));

			if (
				err instanceof MediaAddressError ||
				unconditionalRetry ||
				attempt === UPLOAD_MAX_RETRIES
			) {
				throw uploadError;
			}

			await sleep(UPLOAD_RETRY_BASE_MS * 2 ** attempt, undefined, {
				signal: abortSignal,
			});
			continue;
		}

		if (response.ok) {
			const receipt = await readUploadReceipt(
				response,
				presignedUrl,
				contentLength,
			);
			abortSignal?.throwIfAborted();
			return receipt;
		}

		const body = await readStorageResponseBody(response);
		if (
			ifNoneMatch &&
			recordingAttempt &&
			isUnsupportedIfNoneMatchResponse(response.status, body) &&
			isAttemptOutput(presignedUrl, recordingAttempt)
		) {
			console.warn(
				"[media-video] Storage does not support If-None-Match; retrying PUT without it",
			);
			ifNoneMatch = undefined;
			unconditionalRetry = true;
			continue;
		}

		const responseError = storageResponseErrorFromBody(
			"Storage upload failed",
			response,
			body,
		);

		if (
			unconditionalRetry ||
			!isRetryableUploadStatus(response.status) ||
			attempt === UPLOAD_MAX_RETRIES
		) {
			throw responseError;
		}

		await sleep(UPLOAD_RETRY_BASE_MS * 2 ** attempt, undefined, {
			signal: abortSignal,
		});
	}
}

export async function uploadToS3(
	data: Uint8Array | Blob,
	presignedUrl: string,
	contentType: string,
	abortSignal?: AbortSignal,
): Promise<void> {
	abortSignal?.throwIfAborted();
	const blob =
		data instanceof Blob
			? data
			: new Blob([new Uint8Array(data)], { type: contentType });

	await uploadWithRetry(
		presignedUrl,
		contentType,
		blob.size,
		() => blob,
		undefined,
		abortSignal,
	);
}

export async function uploadFileToS3(
	filePath: string,
	presignedUrl: string,
	contentType: string,
	abortSignal?: AbortSignal,
): Promise<StorageUploadReceipt> {
	abortSignal?.throwIfAborted();
	const fileHandle = file(filePath);

	return uploadWithRetry(
		presignedUrl,
		contentType,
		fileHandle.size,
		() => file(filePath),
		undefined,
		abortSignal,
	);
}

async function postMultipartJson<TBody extends Record<string, unknown>>(
	url: string,
	body: TBody,
	webhookSecret: string | undefined,
	abortSignal?: AbortSignal,
): Promise<Response> {
	abortSignal?.throwIfAborted();
	const headers: Record<string, string> = {
		"Content-Type": "application/json",
	};
	if (webhookSecret) {
		headers["x-media-server-secret"] = webhookSecret;
	}

	return await fetchGuardedMedia(url, {
		method: "POST",
		redirect: "error",
		headers,
		body: JSON.stringify(body),
		signal: uploadSignal(abortSignal),
	});
}

async function getMultipartPartUrl(
	target: Extract<StorageUploadTarget, { type: "multipart" }>,
	partNumber: number,
	contentLength: number,
	abortSignal?: AbortSignal,
): Promise<string> {
	const response = await postMultipartJson(
		target.signPartUrl,
		{
			videoId: target.videoId,
			generation: target.generation,
			attemptId: target.attemptId,
			loomImportAttemptId: target.loomImportAttemptId,
			key: target.key,
			uploadId: target.uploadId,
			partNumber,
			contentLength,
		},
		target.webhookSecret,
		abortSignal,
	);

	if (!response.ok) {
		throw await storageResponseError("Multipart part signing failed", response);
	}

	const data = await response.json().catch(() => null);
	abortSignal?.throwIfAborted();
	const url = (data as { url?: unknown } | null)?.url;
	if (typeof url !== "string" || !url) {
		throw new Error("Multipart part signing returned an invalid URL");
	}

	return url;
}

async function uploadMultipartPart(
	url: string,
	body: Blob,
	contentLength: number,
	partNumber: number,
	abortSignal?: AbortSignal,
): Promise<string> {
	let lastError: Error | undefined;

	for (let attempt = 0; attempt <= UPLOAD_MAX_RETRIES; attempt++) {
		abortSignal?.throwIfAborted();
		let response: Response;
		try {
			response = await fetchGuardedMedia(url, {
				method: "PUT",
				headers: {
					"Content-Length": contentLength.toString(),
				},
				body,
				signal: uploadSignal(abortSignal),
			});
		} catch (err) {
			abortSignal?.throwIfAborted();
			const uploadError = err instanceof Error ? err : new Error(String(err));

			if (err instanceof MediaAddressError || attempt === UPLOAD_MAX_RETRIES) {
				throw uploadError;
			}

			lastError = uploadError;
			await sleep(UPLOAD_RETRY_BASE_MS * 2 ** attempt, undefined, {
				signal: abortSignal,
			});
			continue;
		}

		if (response.ok) {
			const etag = response.headers.get("etag");
			await response.body?.cancel().catch(() => {});
			abortSignal?.throwIfAborted();
			if (!etag) {
				throw new Error(`Multipart upload part ${partNumber} missing ETag`);
			}
			return etag;
		}

		const responseError = await storageResponseError(
			`Multipart upload part ${partNumber} failed`,
			response,
		);

		if (
			!isRetryableUploadStatus(response.status) ||
			attempt === UPLOAD_MAX_RETRIES
		) {
			throw responseError;
		}

		lastError = responseError;
		await sleep(UPLOAD_RETRY_BASE_MS * 2 ** attempt, undefined, {
			signal: abortSignal,
		});
	}

	throw lastError ?? new Error(`Multipart upload part ${partNumber} failed`);
}

async function completeMultipartUpload(
	target: Extract<StorageUploadTarget, { type: "multipart" }>,
	parts: UploadedPart[],
	abortSignal?: AbortSignal,
): Promise<StorageUploadReceipt> {
	const response = await postMultipartJson(
		target.completeUrl,
		{
			videoId: target.videoId,
			generation: target.generation,
			attemptId: target.attemptId,
			loomImportAttemptId: target.loomImportAttemptId,
			key: target.key,
			uploadId: target.uploadId,
			parts,
		},
		target.webhookSecret,
		abortSignal,
	);

	if (!response.ok) {
		throw await storageResponseError(
			"Multipart upload completion failed",
			response,
		);
	}
	const result: unknown = await response.json().catch(() => null);
	abortSignal?.throwIfAborted();
	return {
		objectIdentity: strongUploadIdentity(
			result && typeof result === "object" && "objectIdentity" in result
				? result.objectIdentity
				: undefined,
		),
	};
}

async function abortMultipartUpload(
	target: Extract<StorageUploadTarget, { type: "multipart" }>,
): Promise<void> {
	const response = await postMultipartJson(
		target.abortUrl,
		{
			videoId: target.videoId,
			generation: target.generation,
			attemptId: target.attemptId,
			loomImportAttemptId: target.loomImportAttemptId,
			key: target.key,
			uploadId: target.uploadId,
		},
		target.webhookSecret,
		AbortSignal.timeout(MULTIPART_ABORT_TIMEOUT_MS),
	);

	if (!response.ok) {
		throw await storageResponseError("Multipart upload abort failed", response);
	}
	await response.body?.cancel().catch(() => {});
}

export function multipartUploadConcurrencyFromEnv(
	env: Record<string, string | undefined> = process.env,
): number {
	const value = Number.parseInt(env.MEDIA_SERVER_UPLOAD_CONCURRENCY ?? "", 10);
	return Number.isFinite(value) && value > 0 ? Math.min(value, 16) : 1;
}

async function uploadMultipartParts(
	filePath: string,
	target: Extract<StorageUploadTarget, { type: "multipart" }>,
	abortSignal?: AbortSignal,
): Promise<UploadedPart[]> {
	const fileHandle = file(filePath);
	const contentLength = fileHandle.size;
	const partSize = Math.floor(target.partSize);
	const parts: UploadedPart[] = [];

	abortSignal?.throwIfAborted();
	if (contentLength <= 0) {
		throw new Error("Multipart upload requires a non-empty file");
	}

	if (partSize < MULTIPART_MIN_PART_SIZE_BYTES) {
		throw new Error("Multipart upload part size is too small");
	}

	const partCount = Math.ceil(contentLength / partSize);
	if (partCount > MULTIPART_MAX_PARTS) {
		throw new Error(
			`Multipart upload would require too many parts: ${partCount}/${MULTIPART_MAX_PARTS}`,
		);
	}

	const failed = new AbortController();
	const signal = abortSignal
		? AbortSignal.any([abortSignal, failed.signal])
		: failed.signal;
	let nextPart = 1;
	const worker = async () => {
		while (nextPart <= partCount) {
			const partNumber = nextPart++;
			const start = (partNumber - 1) * partSize;
			const end = Math.min(start + partSize, contentLength);
			const partLength = end - start;
			const url = await getMultipartPartUrl(
				target,
				partNumber,
				partLength,
				signal,
			);
			const etag = await uploadMultipartPart(
				url,
				fileHandle.slice(start, end),
				partLength,
				partNumber,
				signal,
			);
			parts.push({ partNumber, etag, size: partLength });
		}
	};
	const workers = Array.from(
		{ length: Math.min(multipartUploadConcurrencyFromEnv(), partCount) },
		() => worker(),
	);
	try {
		await Promise.all(workers);
	} catch (error) {
		failed.abort();
		await Promise.allSettled(workers);
		throw error;
	}
	return parts.sort((a, b) => a.partNumber - b.partNumber);
}

async function abortMultipartUploadQuietly(
	target: Extract<StorageUploadTarget, { type: "multipart" }>,
) {
	await abortMultipartUpload(target).catch((abortError) => {
		console.warn(
			"Multipart upload abort failed:",
			abortError instanceof Error ? abortError.message : abortError,
		);
	});
}

async function uploadFileMultipart(
	filePath: string,
	target: Extract<StorageUploadTarget, { type: "multipart" }>,
	abortSignal?: AbortSignal,
): Promise<StorageUploadReceipt> {
	try {
		const parts = await uploadMultipartParts(filePath, target, abortSignal);
		return await completeMultipartUpload(target, parts, abortSignal);
	} catch (error) {
		await abortMultipartUploadQuietly(target);
		throw error;
	}
}

export interface PendingStorageUpload {
	// Publishes the upload; for multipart targets this is the only step that creates the object.
	finish(): Promise<StorageUploadReceipt>;
	// Stops early work and waits for it to settle, leaving the target to the caller's abort.
	cancel(): Promise<void>;
}

// Multipart parts are invisible until the upload is completed, so they can be sent while the caller
// is still checking the file; single PUT targets only upload once finish() is called.
export function beginStorageUpload(
	filePath: string,
	target: StorageUploadTarget,
	contentType: string,
	abortSignal?: AbortSignal,
): PendingStorageUpload {
	if (target.type !== "multipart")
		return {
			finish: () =>
				uploadFileToStorage(filePath, target, contentType, abortSignal),
			cancel: async () => {},
		};
	const early = new AbortController();
	const signal = abortSignal
		? AbortSignal.any([abortSignal, early.signal])
		: early.signal;
	const parts = uploadMultipartParts(filePath, target, signal);
	parts.catch(() => {});
	return {
		finish: async () => {
			try {
				return await completeMultipartUpload(target, await parts, abortSignal);
			} catch (error) {
				await abortMultipartUploadQuietly(target);
				throw error;
			}
		},
		cancel: async () => {
			early.abort();
			await parts.catch(() => {});
		},
	};
}

export async function abortStorageUploadTarget(
	target: StorageUploadTarget,
): Promise<void> {
	if (target.type === "put") return;
	await abortMultipartUpload(target);
}

export async function uploadFileToStorage(
	filePath: string,
	target: StorageUploadTarget,
	contentType: string,
	abortSignal?: AbortSignal,
): Promise<StorageUploadReceipt> {
	if (target.type === "put") {
		return uploadWithRetry(
			target.url,
			contentType,
			file(filePath).size,
			() => file(filePath),
			target.ifNoneMatch,
			abortSignal,
			target.recordingAttempt,
		);
	}

	return uploadFileMultipart(filePath, target, abortSignal);
}

export async function copyFileToMp4(
	inputPath: string,
): Promise<TempFileHandle> {
	const metadata = await probeVideoFile(inputPath);
	return await processVideo(inputPath, metadata, {
		maxWidth: metadata.width > 0 ? metadata.width : undefined,
		maxHeight: metadata.height > 0 ? metadata.height : undefined,
		remuxOnly: true,
	});
}

export async function muxMediaTracksToMp4(
	videoInputPath: string,
	audioInputPath: string | null,
	outputPath: string,
	abortSignal?: AbortSignal,
): Promise<void> {
	abortSignal?.throwIfAborted();
	abortSignal = AbortSignal.any([
		...(abortSignal ? [abortSignal] : []),
		AbortSignal.timeout(PROCESS_TIMEOUT_MS),
	]);
	const startedAt = performance.now();
	const timing = await readRecordingVideoTiming(videoInputPath, {
		abortSignal,
		timeoutMs: PROCESS_TIMEOUT_MS,
	});
	abortSignal?.throwIfAborted();
	const lastTimestamp = timing.lastTimestampTicks - timing.firstTimestampTicks;
	// FFmpeg 7 can discard a fragmented MP4's stored final sample duration.
	const videoTimingFilter = `setts=pts=PTS:dts=DTS:duration=if(eq(PTS-STARTPTS\\,${lastTimestamp})\\,${timing.lastDurationTicks}\\,DURATION)`;
	const audioTiming = audioInputPath
		? await readRecordingAudioTail(audioInputPath, abortSignal, true)
		: undefined;
	if (audioTiming && audioTiming.packetCount === undefined)
		throw new Error("Recording audio packet count is missing");
	// FFmpeg synthesizes nominal AAC durations, so bind the final duration to the stored source sample.
	const audioTimingFilter = audioTiming?.packetCount
		? `setts=duration=if(eq(N\\,${audioTiming.packetCount - 1})\\,${audioTiming.durationTicks}\\,DURATION)`
		: undefined;
	const args = audioInputPath
		? [
				"ffmpeg",
				"-hide_banner",
				"-y",
				"-copyts",
				"-i",
				videoInputPath,
				"-i",
				audioInputPath,
				"-map",
				"0:v:0",
				"-map",
				"1:a:0",
				"-c",
				"copy",
				"-bsf:v",
				videoTimingFilter,
				...(audioTimingFilter ? ["-bsf:a", audioTimingFilter] : []),
				"-avoid_negative_ts",
				"disabled",
				"-movie_timescale",
				"1000000",
				"-movflags",
				"+faststart",
				outputPath,
			]
		: [
				"ffmpeg",
				"-hide_banner",
				"-y",
				"-copyts",
				"-i",
				videoInputPath,
				"-map",
				"0:v:0",
				"-c:v",
				"copy",
				"-bsf:v",
				videoTimingFilter,
				"-an",
				"-avoid_negative_ts",
				"disabled",
				"-movie_timescale",
				"1000000",
				"-movflags",
				"+faststart",
				outputPath,
			];

	const remainingMs = PROCESS_TIMEOUT_MS - (performance.now() - startedAt);
	if (remainingMs <= 0) {
		throw new RecordingTimingError("Recording mux timed out", true);
	}
	await runFfmpegCommand(args, remainingMs, abortSignal);
}
