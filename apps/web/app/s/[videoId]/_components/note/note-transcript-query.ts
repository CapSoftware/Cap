import type { Video } from "@cap/web-domain";
import { type QueryClient, queryOptions } from "@tanstack/react-query";
import { getNoteTranscript } from "@/actions/videos/get-note-transcript";

export const noteTranscriptQuery = (videoId: Video.VideoId, version: number) =>
	queryOptions({
		queryKey: ["noteTranscript", videoId, version],
		queryFn: async () => {
			const result = await getNoteTranscript(videoId);
			if (!result.success) throw new Error("Transcript unavailable");
			return result.turns;
		},
		staleTime: Number.POSITIVE_INFINITY,
		gcTime: Number.POSITIVE_INFINITY,
		refetchOnWindowFocus: false,
		refetchOnReconnect: false,
		retry: false,
	});

export const prefetchNoteTranscript = (
	queryClient: QueryClient,
	videoId: Video.VideoId,
	version: number,
) => {
	const query = noteTranscriptQuery(videoId, version);
	if (queryClient.getQueryState(query.queryKey)) return;
	void queryClient.prefetchQuery(query);
};
