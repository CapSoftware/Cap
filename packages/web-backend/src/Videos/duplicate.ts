import {
	areCaptionsCurrent,
	hasReplacementKey,
	isPublishedVideoFile,
	startsCaptionsOver,
} from "../Storage/published-files.ts";
import {
	getPublishedRecordingCopyKeys,
	isInternalRecordingKey,
} from "../Storage/recording-output.ts";

type DuplicatedVideo = Parameters<typeof getPublishedRecordingCopyKeys>[0];

export function getDuplicateVideoSource<V extends DuplicatedVideo>(
	video: V,
): V["source"] | { type: "webMP4" | "desktopMP4" } {
	return getPublishedRecordingCopyKeys(video).length > 0
		? { type: video.source.type === "webMP4" ? "webMP4" : "desktopMP4" }
		: video.source;
}

export function planVideoDuplicate(
	video: DuplicatedVideo,
	{
		hasSavedEdit,
		job,
		metadata,
		transcriptionStatus,
	}: {
		hasSavedEdit: boolean;
		job: { errorCode: string | null; updatedAt: Date } | undefined;
		metadata: unknown;
		transcriptionStatus: string | null;
	},
) {
	const prefix = `${video.ownerId}/${video.id}/`;
	const publishedKeys = getPublishedRecordingCopyKeys(video);
	// A video with another film than the one it was recorded with. Its duplicate
	// starts from the film it shows now.
	const replaced =
		hasSavedEdit ||
		hasReplacementKey(video) ||
		job?.errorCode === "output-replaced" ||
		(job?.errorCode === "video-deleting" &&
			["desktopMP4", "webMP4"].includes(video.source.type));
	const copiesFile = (key: string, writtenAt: Date | undefined) => {
		if (!replaced)
			return !(
				publishedKeys.length > 0 && key.startsWith(`${prefix}segments/`)
			);
		if (startsCaptionsOver(video, key))
			return areCaptionsCurrent(key, {
				uploadedAt: job?.updatedAt,
				writtenAt,
				isTranscribed: () => transcriptionStatus === "COMPLETE",
			});
		return isPublishedVideoFile(video, () => metadata, key);
	};
	return {
		publishedKeys,
		copiesListedKey: (key: string, writtenAt?: Date) =>
			!key.includes("/comments/") &&
			!isInternalRecordingKey(key) &&
			!publishedKeys.includes(key) &&
			copiesFile(key, writtenAt),
	};
}

export function getDuplicateVideoMetadata<M extends Record<string, unknown>>(
	metadata: M,
): M {
	const copied = { ...metadata };
	delete copied.desktopRecordingUpload;
	delete copied.customCreatedAt;
	delete copied.editProcessing;
	return copied;
}
