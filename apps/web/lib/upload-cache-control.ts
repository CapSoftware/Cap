import { getStorageKeyExtension } from "@/lib/media-processing-policy";

export const FINISHED_UPLOAD_CACHE_CONTROL =
	"public, max-age=31536000, immutable";

const FINISHED_UPLOAD_EXTENSIONS = new Set([
	"aac",
	"jpeg",
	"jpg",
	"m4s",
	"mp3",
	"mp4",
	"png",
	"ts",
	"webm",
]);

export function cacheControlForFinishedUpload(key: string) {
	const extension = getStorageKeyExtension(key);
	return extension !== null && FINISHED_UPLOAD_EXTENSIONS.has(extension)
		? FINISHED_UPLOAD_CACHE_CONTROL
		: undefined;
}
