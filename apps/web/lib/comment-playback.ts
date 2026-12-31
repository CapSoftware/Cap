function playbackKey(source: unknown) {
	return source &&
		typeof source === "object" &&
		"outputKey" in source &&
		typeof source.outputKey === "string"
		? source.outputKey
		: undefined;
}

function sourceType(source: unknown) {
	return source && typeof source === "object" && "type" in source
		? source.type
		: undefined;
}

export function samePlayback(
	videoId: string,
	originalSource: unknown,
	currentSource: unknown,
) {
	const before = playbackKey(originalSource);
	const after = playbackKey(currentSource);
	if (!before && !after)
		return sourceType(originalSource) === sourceType(currentSource);
	if (before === after) return true;
	if (!before || !after) return false;
	const relative = (key: string) => {
		const slash = key.indexOf("/");
		return slash > 0 && key.startsWith(`/${videoId}/`, slash)
			? key.slice(slash)
			: null;
	};
	const original = relative(before);
	return original !== null && original === relative(after);
}
