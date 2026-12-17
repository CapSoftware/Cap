import {
	getPublishedRecordingCopyKeys,
	isInternalRecordingKey,
} from "../Storage/recording-output.ts";

type DuplicatedVideo = Parameters<typeof getPublishedRecordingCopyKeys>[0];

export function planVideoDuplicate<V extends DuplicatedVideo>(video: V) {
	const prefix = `${video.ownerId}/${video.id}/`;
	const publishedKeys = getPublishedRecordingCopyKeys(video);
	const published = publishedKeys.length > 0;
	const source: V["source"] | { type: "webMP4" | "desktopMP4" } = published
		? { type: video.source.type === "webMP4" ? "webMP4" : "desktopMP4" }
		: withoutHlsLadder(video.source);
	return {
		publishedKeys,
		copiesListedKey: (key: string) =>
			!key.includes("/comments/") &&
			!isInternalRecordingKey(key) &&
			!publishedKeys.includes(key) &&
			!(published && key.startsWith(`${prefix}segments/`)),
		source,
	};
}

// A share ladder lives under the original video's prefix, which the copy
// cannot play from, so the copy starts on its progressive MP4.
function withoutHlsLadder<S extends object>(source: S): S {
	if (!("hlsMasterKey" in source)) return source;
	const { hlsMasterKey: _hlsMasterKey, ...rest } = source as S & {
		hlsMasterKey?: unknown;
	};
	return rest as S;
}

export function getDuplicateVideoMetadata<M extends Record<string, unknown>>(
	metadata: M,
): M {
	const copied = { ...metadata };
	delete copied.desktopRecordingUpload;
	delete copied.customCreatedAt;
	return copied;
}
