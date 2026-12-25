import { db } from "@cap/database";
import { videoEdits } from "@cap/database/schema";
import { getCustomThumbnailKey } from "@cap/web-backend/src/Storage/custom-thumbnail";
import { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Effect, Option } from "effect";
import { isStorageObjectNotFound } from "@/lib/storage-not-found";
import { getEditSourceKey } from "@/lib/video-edit-processing";

type StoredVideo = Pick<Video.Video, "id" | "ownerId" | "source" | "metadata">;

// Storage resolves these names to the current film, thumbnail and preview.
const PUBLISHED_NAMES = new Set([
	"result.mp4",
	"screenshot/screen-capture.jpg",
	"preview/animated-preview.gif",
	"transcription.vtt",
]);

const TRANSLATED_CAPTIONS =
	/^transcription\.[a-z]{2,3}(-[a-z0-9]{2,8})?\.vtt$/i;

type HeadObject<E, R> = (key: string) => Effect.Effect<unknown, E, R>;

const hasSavedEdit = async (videoId: Video.VideoId) => {
	const [edit] = await db()
		.select({ videoId: videoEdits.videoId })
		.from(videoEdits)
		.where(eq(videoEdits.videoId, videoId))
		.limit(1);
	return edit !== undefined;
};

// Current edits are named in the key of the published film. Older ones wrote
// result.mp4 and only have a row in video_edits. A duplicate has neither, but
// it has no output key and brings along the original that the first edit kept.
export const isEditedVideo = <E, R>(
	video: Pick<StoredVideo, "id" | "ownerId" | "source">,
	headObject: HeadObject<E, R>,
) =>
	Effect.gen(function* () {
		const { type, outputKey } = video.source;
		if (type !== "desktopMP4" && type !== "webMP4") return false;
		if (
			outputKey?.startsWith(
				`${video.ownerId}/${video.id}/.recording/outputs/edit-`,
			)
		)
			return true;
		if (yield* Effect.tryPromise(() => hasSavedEdit(video.id))) return true;
		if (outputKey) return false;
		return yield* headObject(getEditSourceKey(video.ownerId, video.id)).pipe(
			Effect.as(true),
			Effect.catchIf(isStorageObjectNotFound, () => Effect.succeed(false)),
		);
	});

function isPublishedVideoFile(video: StoredVideo, key: string) {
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
				metadata: Option.getOrNull(video.metadata),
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

// Viewers of an edited video get its published files and nothing else.
export const canViewerReadVideoFile = <E, R>(
	video: StoredVideo,
	key: string,
	headObject: HeadObject<E, R>,
) =>
	isPublishedVideoFile(video, key)
		? Effect.succeed(true)
		: isEditedVideo(video, headObject).pipe(Effect.map((edited) => !edited));
