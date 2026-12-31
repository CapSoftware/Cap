export function getEditSourceKey(ownerId: string, videoId: string) {
	return `${ownerId}/${videoId}/source/original.mp4`;
}

// source/original.mp4 is never overwritten. When it is not the film that is
// shown now, the first edit keeps the shown film under a name of its own.
export function getShownFilmSourceKey(
	ownerId: string,
	videoId: string,
	filmId: string,
) {
	return `${ownerId}/${videoId}/source/film-${filmId}.mp4`;
}

export function isEditSourceObjectKey(key: string) {
	return key.split("/")[2] === "source";
}

export function isEditSourceKey({
	ownerId,
	videoId,
	rawFileKey,
}: {
	ownerId: string;
	videoId: string;
	rawFileKey: string | null | undefined;
}) {
	const prefix = `${ownerId}/${videoId}/source/`;
	return (
		rawFileKey?.startsWith(prefix) === true &&
		/^(original|film-[0-9a-f]+)\.mp4$/.test(rawFileKey.slice(prefix.length))
	);
}
