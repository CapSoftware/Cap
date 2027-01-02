import type { Conversion, InputTrack } from "mediabunny";

export type CompressionPresetId = "smaller" | "balanced" | "quality";

export type ResolutionLimitId = "original" | "1080" | "720" | "480";

export type CompressionPreset = {
	id: CompressionPresetId;
	label: string;
	hint: string;
	bitsPerPixel: number;
	maxShareOfSource: number;
	audioBitrate: number;
};

export const COMPRESSION_PRESETS: CompressionPreset[] = [
	{
		id: "smaller",
		label: "Smaller file",
		hint: "Smallest size, softer detail",
		bitsPerPixel: 0.04,
		maxShareOfSource: 0.35,
		audioBitrate: 96_000,
	},
	{
		id: "balanced",
		label: "Balanced",
		hint: "Good for most videos",
		bitsPerPixel: 0.07,
		maxShareOfSource: 0.55,
		audioBitrate: 128_000,
	},
	{
		id: "quality",
		label: "Higher quality",
		hint: "Keeps more detail",
		bitsPerPixel: 0.1,
		maxShareOfSource: 0.75,
		audioBitrate: 128_000,
	},
];

export const RESOLUTION_LIMITS: Array<{
	id: ResolutionLimitId;
	label: string;
	shortSide: number | null;
}> = [
	{ id: "original", label: "Keep original", shortSide: null },
	{ id: "1080", label: "1080p", shortSide: 1080 },
	{ id: "720", label: "720p", shortSide: 720 },
	{ id: "480", label: "480p", shortSide: 480 },
];

export const MAX_COMPRESSOR_FILE_SIZE = 500 * 1024 * 1024;

export const SUPPORTED_COMPRESSOR_EXTENSIONS = ["mp4", "mov", "m4v", "webm"];

const MIN_VIDEO_BITRATE = 250_000;
const DEFAULT_FRAME_RATE = 30;

export function getCompressionPreset(id: CompressionPresetId) {
	return (
		COMPRESSION_PRESETS.find((preset) => preset.id === id) ??
		(COMPRESSION_PRESETS[1] as CompressionPreset)
	);
}

export function isSupportedCompressorFile(file: {
	name: string;
	type: string;
}) {
	const extension = file.name.split(".").pop()?.toLowerCase() ?? "";
	if (SUPPORTED_COMPRESSOR_EXTENSIONS.includes(extension)) return true;
	return (
		file.type === "video/mp4" ||
		file.type === "video/quicktime" ||
		file.type === "video/webm" ||
		file.type === "video/x-m4v"
	);
}

const toEven = (value: number) => Math.max(2, Math.round(value / 2) * 2);

export function getOutputDimensions(
	width: number,
	height: number,
	limit: ResolutionLimitId,
) {
	const shortSide =
		RESOLUTION_LIMITS.find((option) => option.id === limit)?.shortSide ?? null;
	const sourceShortSide = Math.min(width, height);

	if (shortSide === null || sourceShortSide <= shortSide) {
		return { width: toEven(width), height: toEven(height) };
	}

	const scale = shortSide / sourceShortSide;
	return { width: toEven(width * scale), height: toEven(height * scale) };
}

export function getTargetBitrates({
	fileSize,
	durationSeconds,
	width,
	height,
	frameRate,
	preset,
}: {
	fileSize: number;
	durationSeconds: number;
	width: number;
	height: number;
	frameRate: number | null;
	preset: CompressionPreset;
}) {
	const fps =
		frameRate && Number.isFinite(frameRate) && frameRate > 0
			? Math.min(frameRate, 60)
			: DEFAULT_FRAME_RATE;
	const fromResolution = width * height * fps * preset.bitsPerPixel;

	const sourceBitrate =
		durationSeconds > 0 ? (fileSize * 8) / durationSeconds : Infinity;
	const fromSource = sourceBitrate * preset.maxShareOfSource;

	const audio = Math.min(
		preset.audioBitrate,
		Math.max(64_000, sourceBitrate * 0.1),
	);
	const video = Math.max(
		MIN_VIDEO_BITRATE,
		Math.round(Math.min(fromResolution, fromSource - audio)),
	);

	return { video, audio: Math.round(audio) };
}

// iPhones can save the same sound as AAC and as spatial "apac", which browsers can't read. Either can be
// the default track, so mediabunny's `tracks: "primary"` could keep the wrong one.
export async function getLostTracks({
	utilizedTracks,
	discardedTracks,
}: Pick<Conversion, "utilizedTracks" | "discardedTracks">) {
	const lostTracks: InputTrack[] = [];
	for (const { track } of discardedTracks) {
		const isSpatialCopy =
			(await track.getInternalCodecId()) === "apac" &&
			utilizedTracks.some(({ type }) => type === "audio");
		if (!isSpatialCopy) lostTracks.push(track);
	}
	return lostTracks;
}

export function formatFileSize(bytes: number) {
	if (bytes < 1024 * 1024) {
		return `${Math.max(1, Math.round(bytes / 1024))} KB`;
	}
	if (bytes < 1024 * 1024 * 1024) {
		return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
	}
	return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function getSizeReduction(originalSize: number, newSize: number) {
	if (originalSize <= 0) return 0;
	return Math.round((1 - newSize / originalSize) * 100);
}

export function getCompressedFileName(fileName: string) {
	const dotIndex = fileName.lastIndexOf(".");
	const baseName = dotIndex > 0 ? fileName.slice(0, dotIndex) : fileName;
	return `${baseName}-compressed.mp4`;
}
