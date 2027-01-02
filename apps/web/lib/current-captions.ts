import { db } from "@cap/database";
import { videoProcessingJobs } from "@cap/database/schema";
import {
	areCaptionsCurrent,
	startsCaptionsOver,
} from "@cap/web-backend/src/Storage/published-files";
import type { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Effect, Option } from "effect";
import { isStorageObjectNotFound } from "@/lib/storage-not-found";

type CaptionedVideo = Pick<
	Video.Video,
	"id" | "ownerId" | "source" | "transcriptionStatus"
>;

const filmUploadedAt = async (videoId: Video.VideoId) => {
	const [job] = await db()
		.select({ updatedAt: videoProcessingJobs.updatedAt })
		.from(videoProcessingJobs)
		.where(eq(videoProcessingJobs.videoId, videoId))
		.limit(1);
	return job?.updatedAt;
};

export const hasCurrentCaptions = <E, R>(
	video: CaptionedVideo,
	key: string,
	headObject: (key: string) => Effect.Effect<{ LastModified?: Date }, E, R>,
) =>
	Effect.gen(function* () {
		if (!startsCaptionsOver(video, key)) return true;
		const uploadedAt = yield* Effect.tryPromise(() => filmUploadedAt(video.id));
		const file = yield* headObject(key).pipe(
			Effect.map(Option.some),
			Effect.catchIf(isStorageObjectNotFound, () =>
				Effect.succeed(Option.none<{ LastModified?: Date }>()),
			),
		);
		if (Option.isNone(file)) return false;
		return areCaptionsCurrent(key, {
			uploadedAt,
			writtenAt: file.value.LastModified,
			isTranscribed: () =>
				Option.contains(video.transcriptionStatus, "COMPLETE" as const),
		});
	});
