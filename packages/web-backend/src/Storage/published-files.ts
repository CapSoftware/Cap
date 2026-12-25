import { Video } from "@cap/web-domain";
import { getCustomThumbnailKey } from "./custom-thumbnail.ts";
import type { getPublishedRecordingOutputKey } from "./recording-output.ts";

type StoredVideo = Parameters<typeof getPublishedRecordingOutputKey>[0];

const CAPTIONS = "transcription.vtt";
const TRANSLATED_CAPTIONS =
	/^transcription\.[a-z]{2,3}(-[a-z0-9]{2,8})?\.vtt$/i;

// Storage resolves these names to the current film, thumbnail and preview.
const PUBLISHED_NAMES = new Set([
	"result.mp4",
	"screenshot/screen-capture.jpg",
	"preview/animated-preview.gif",
	CAPTIONS,
]);

const hasOutputNamed = (video: StoredVideo, name: string) =>
	video.source.outputKey?.startsWith(
		`${video.ownerId}/${video.id}/.recording/outputs/${name}`,
	) === true;

// Edits and new uploads of the film name themselves in its key.
export const hasReplacementKey = (video: StoredVideo) =>
	hasOutputNamed(video, "edit-") || hasOutputNamed(video, "reupload-");

export function isPublishedVideoFile(
	video: StoredVideo,
	getMetadata: () => unknown,
	key: string,
) {
	const prefix = `${video.ownerId}/${video.id}/`;
	if (!key.startsWith(prefix)) return false;
	const name = key.slice(prefix.length);
	if (name.split("/").some((part) => ["", ".", ".."].includes(part)))
		return false;
	if (
		PUBLISHED_NAMES.has(name) ||
		TRANSLATED_CAPTIONS.test(name) ||
		name.startsWith("comments/")
	)
		return true;
	if (name.startsWith("thumbnail/"))
		return (
			key ===
			getCustomThumbnailKey({
				id: video.id,
				ownerId: video.ownerId,
				metadata: getMetadata(),
			})
		);
	const { outputKey, thumbnailKey, previewKey } = video.source;
	return [
		outputKey,
		thumbnailKey,
		previewKey,
		Video.getAudioLevelOutputKey(video),
	].includes(key);
}

// Captions belong to the film they were made for, so a new upload of the film
// starts over with them.
export function startsCaptionsOver(video: StoredVideo, key: string) {
	const prefix = `${video.ownerId}/${video.id}/`;
	if (!hasOutputNamed(video, "reupload-") || !key.startsWith(prefix))
		return false;
	const name = key.slice(prefix.length);
	return name === CAPTIONS || TRANSLATED_CAPTIONS.test(name);
}

// Only captions written after the upload belong to it. Storage without file
// times counts on the transcription status, which starts over with the upload.
export const areCaptionsCurrent = (
	key: string,
	{
		uploadedAt,
		writtenAt,
		isTranscribed,
	}: {
		uploadedAt: Date | undefined;
		writtenAt: Date | undefined;
		isTranscribed: () => boolean;
	},
) =>
	uploadedAt && writtenAt
		? writtenAt > uploadedAt
		: key.endsWith(`/${CAPTIONS}`) && isTranscribed();
