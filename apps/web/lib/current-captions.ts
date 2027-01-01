import { db } from "@cap/database";
import { videoProcessingJobs } from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Effect, Option } from "effect";
import { isStorageObjectNotFound } from "@/lib/storage-not-found";

type CaptionedVideo = Pick<
	Video.Video,
	"id" | "ownerId" | "source" | "transcriptionStatus"
>;

const CAPTIONS = "transcription.vtt";
const TRANSLATED_CAPTIONS =
	/^transcription\.[a-z]{2,3}(-[a-z0-9]{2,8})?\.vtt$/i;

const filmUploadedAt = async (videoId: Video.VideoId) => {
	const [job] = await db()
		.select({ updatedAt: videoProcessingJobs.updatedAt })
		.from(videoProcessingJobs)
		.where(eq(videoProcessingJobs.videoId, videoId))
		.limit(1);
	return job?.updatedAt;
};

// Captions belong to the film they were made for. When the film was uploaded
// again, only captions written after that belong to it. Storage without file
// times counts on the transcription status, which starts over with the upload.
export const hasCurrentCaptions = <E, R>(
	video: CaptionedVideo,
	key: string,
	headObject: (key: string) => Effect.Effect<{ LastModified?: Date }, E, R>,
) =>
	Effect.gen(function* () {
		const prefix = `${video.ownerId}/${video.id}/`;
		if (
			!video.source.outputKey?.startsWith(
				`${prefix}.recording/outputs/reupload-`,
			)
		)
			return true;
		const name = key.startsWith(prefix) ? key.slice(prefix.length) : "";
		if (name !== CAPTIONS && !TRANSLATED_CAPTIONS.test(name)) return true;
		const uploadedAt = yield* Effect.tryPromise(() => filmUploadedAt(video.id));
		const file = yield* headObject(key).pipe(
			Effect.map(Option.some),
			Effect.catchIf(isStorageObjectNotFound, () =>
				Effect.succeed(Option.none<{ LastModified?: Date }>()),
			),
		);
		if (Option.isNone(file)) return false;
		const writtenAt = file.value.LastModified;
		if (uploadedAt && writtenAt) return writtenAt > uploadedAt;
		return (
			name === CAPTIONS &&
			Option.contains(video.transcriptionStatus, "COMPLETE" as const)
		);
	});
