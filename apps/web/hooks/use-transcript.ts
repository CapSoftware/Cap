import type { Video } from "@cap/web-domain";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { getTranscript } from "@/actions/videos/get-transcript";

export const TRANSCRIPT_FILE_MISSING = "Transcript file not found";

export const transcriptQueryOptions = (videoId: Video.VideoId) => ({
	queryKey: ["transcript", videoId],
	queryFn: async () => {
		const result = await getTranscript(videoId);

		if (result.success) {
			if (result.content?.trim()) return result.content;
			throw new Error(TRANSCRIPT_FILE_MISSING);
		}
		if (result.message === "Transcript is not ready yet") {
			throw new Error("TRANSCRIPT_NOT_READY");
		}
		throw new Error(result.message);
	},
	staleTime: 30 * 60 * 1000,
	gcTime: 60 * 60 * 1000,
	retry: (failureCount: number, error: Error) => {
		if (error.message === "TRANSCRIPT_NOT_READY") {
			return failureCount < 3;
		}
		return false;
	},
	retryDelay: 1000,
});

export const useTranscript = (
	videoId: Video.VideoId,
	transcriptionStatus?: string | null,
) => {
	const queryClient = useQueryClient();
	const previousStatus = useRef(transcriptionStatus);

	useEffect(() => {
		if (
			previousStatus.current !== "COMPLETE" &&
			transcriptionStatus === "COMPLETE"
		) {
			queryClient.invalidateQueries({ queryKey: ["transcript", videoId] });
		}
		previousStatus.current = transcriptionStatus;
	}, [transcriptionStatus, videoId, queryClient]);

	return useQuery({
		...transcriptQueryOptions(videoId),
		enabled: transcriptionStatus === "COMPLETE",
		refetchOnWindowFocus: false,
	});
};

export const useInvalidateTranscript = () => {
	const queryClient = useQueryClient();

	return (videoId: string) => {
		queryClient.invalidateQueries({ queryKey: ["transcript", videoId] });
	};
};
