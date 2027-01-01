import type { Video } from "@cap/web-domain";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { videoStatusQueryOptions } from "@/lib/video-status-query";
import {
	TRANSCRIPT_FILE_MISSING,
	transcriptQueryOptions,
	useInvalidateTranscript,
} from "./use-transcript";

export const useRetryTranscription = (
	videoId: Video.VideoId,
	shownStatus: string | null | undefined,
	onStarted: () => void,
) => {
	const queryClient = useQueryClient();
	const invalidateTranscript = useInvalidateTranscript();

	return useMutation({
		mutationFn: async (): Promise<"started" | "changed" | "current"> => {
			// Also updates the page. The route checks again, so a failed read may go on.
			const current = await queryClient
				.fetchQuery({
					...videoStatusQueryOptions(videoId),
					retry: false,
					staleTime: 0,
				})
				.catch(() => null);

			if (current?.transcriptionStatus === "PROCESSING") {
				// Reading the status starts a transcription that never ran.
				return shownStatus ? "current" : "started";
			}
			if (current?.transcriptionStatus === "COMPLETE") {
				try {
					await queryClient.fetchQuery({
						...transcriptQueryOptions(videoId),
						staleTime: 0,
					});
					return "current";
				} catch (error) {
					if (
						!(error instanceof Error) ||
						error.message !== TRANSCRIPT_FILE_MISSING
					) {
						throw error;
					}
				}
			}

			const response = await fetch(
				`/api/videos/${videoId}/retry-transcription`,
				{
					method: "POST",
					headers: { "Content-Type": "application/json" },
				},
			);
			if (response.status === 409) return "changed";
			if (!response.ok) {
				const errorText = await response.text();
				throw new Error(`Failed to retry transcription: ${errorText}`);
			}
			return "started";
		},
		onSuccess: (result) => {
			if (result === "current") return;
			if (result === "started") onStarted();
			invalidateTranscript(videoId);
			queryClient.invalidateQueries({ queryKey: ["videoStatus", videoId] });
		},
	});
};
