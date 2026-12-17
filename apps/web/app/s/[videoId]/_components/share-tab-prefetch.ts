export type ShareTabPrefetch = "summary" | "transcript" | "noteTranscript";

export const shareTabPrefetch = (
	tabId: string,
	isNote: boolean,
): ShareTabPrefetch | null => {
	if (isNote) return tabId === "transcript" ? "noteTranscript" : null;
	return tabId === "summary" || tabId === "transcript" ? tabId : null;
};
