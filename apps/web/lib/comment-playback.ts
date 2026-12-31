export function playbackKey(source: unknown) {
	return source &&
		typeof source === "object" &&
		"outputKey" in source &&
		typeof source.outputKey === "string"
		? source.outputKey
		: undefined;
}

export function samePlayback(videoId: string, before?: string, after?: string) {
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
