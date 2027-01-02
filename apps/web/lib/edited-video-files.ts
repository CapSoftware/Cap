import { db } from "@cap/database";
import { videoEdits, videoProcessingJobs } from "@cap/database/schema";
import {
	hasReplacementKey,
	isPublishedVideoFile,
} from "@cap/web-backend/src/Storage/published-files";
import type { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Effect, Option } from "effect";
import { hasCurrentCaptions } from "@/lib/current-captions";
import {
	DESKTOP_RECORDING_DELETING,
	DESKTOP_RECORDING_OUTPUT_REPLACED,
} from "@/lib/desktop-recording-jobs";
import { isStorageObjectNotFound } from "@/lib/storage-not-found";
import { getEditSourceKey } from "@/lib/video-edit-processing";

type StoredVideo = Pick<
	Video.Video,
	"id" | "ownerId" | "source" | "metadata" | "transcriptionStatus"
>;

type HeadObject<E, R> = (
	key: string,
) => Effect.Effect<{ LastModified?: Date }, E, R>;

const hasSavedEdit = async (videoId: Video.VideoId) => {
	const [edit] = await db()
		.select({ videoId: videoEdits.videoId })
		.from(videoEdits)
		.where(eq(videoEdits.videoId, videoId))
		.limit(1);
	return edit !== undefined;
};

// A deletion takes the place of the note about a replacement.
const isReplacedOrDeleting = async (videoId: Video.VideoId) => {
	const [job] = await db()
		.select({ errorCode: videoProcessingJobs.errorCode })
		.from(videoProcessingJobs)
		.where(eq(videoProcessingJobs.videoId, videoId))
		.limit(1);
	return (
		job?.errorCode === DESKTOP_RECORDING_OUTPUT_REPLACED ||
		job?.errorCode === DESKTOP_RECORDING_DELETING
	);
};

// Older edits wrote result.mp4 and only have a row in video_edits. Every other
// replacement of the film is noted on the recording's processing job. A
// duplicate has neither, but it has no output key and brings along the original
// that the first edit kept.
export const isEditedVideo = <E, R>(
	video: Pick<StoredVideo, "id" | "ownerId" | "source">,
	headObject: HeadObject<E, R>,
) =>
	Effect.gen(function* () {
		const { type, outputKey } = video.source;
		if (type !== "desktopMP4" && type !== "webMP4") return false;
		if (hasReplacementKey(video)) return true;
		if (yield* Effect.tryPromise(() => hasSavedEdit(video.id))) return true;
		if (
			!outputKey &&
			(yield* headObject(getEditSourceKey(video.ownerId, video.id)).pipe(
				Effect.as(true),
				Effect.catchIf(isStorageObjectNotFound, () => Effect.succeed(false)),
			))
		)
			return true;
		return yield* Effect.tryPromise(() => isReplacedOrDeleting(video.id));
	});

export const canViewerReadVideoFile = <E, R>(
	video: StoredVideo,
	key: string,
	headObject: HeadObject<E, R>,
) =>
	isPublishedVideoFile(video, () => Option.getOrNull(video.metadata), key)
		? hasCurrentCaptions(video, key, headObject)
		: isEditedVideo(video, headObject).pipe(Effect.map((edited) => !edited));
