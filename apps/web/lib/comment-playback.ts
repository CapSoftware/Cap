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
	originalGeneration: string | null = null,
	currentGeneration: string | null = null,
) {
	if (
		sourceType(originalSource) === "desktopSegments" &&
		originalGeneration !== null &&
		originalGeneration !== currentGeneration
	)
		return false;
	const before = playbackKey(originalSource);
	const after = playbackKey(currentSource);
	if (
		!before &&
		after &&
		sourceType(originalSource) === "desktopSegments" &&
		sourceType(currentSource) === "desktopMP4"
	) {
		const [owner, recording, dir, outputs, generation, file, extra] =
			after.split("/");
		return (
			!!owner &&
			recording === videoId &&
			dir === ".recording" &&
			outputs === "outputs" &&
			!!generation &&
			generation === originalGeneration &&
			/^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/i.test(
				generation,
			) &&
			!!file &&
			/^[a-zA-Z0-9_-]{1,64}\.mp4$/.test(file) &&
			extra === undefined
		);
	}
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
