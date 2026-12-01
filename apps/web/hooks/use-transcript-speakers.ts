import type { Video } from "@cap/web-domain";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { getTranscriptSpeakers } from "@/actions/videos/get-transcript-speakers";

const transcriptSpeakersQueryKey = (videoId: string) => [
	"transcriptSpeakers",
	videoId,
];

export const useTranscriptSpeakers = (
	videoId: Video.VideoId,
	transcriptionStatus?: string | null,
) =>
	useQuery({
		queryKey: transcriptSpeakersQueryKey(videoId),
		queryFn: () => getTranscriptSpeakers(videoId),
		enabled: transcriptionStatus === "COMPLETE",
		staleTime: 30 * 60 * 1000,
		gcTime: 60 * 60 * 1000,
		refetchOnWindowFocus: false,
		retry: false,
	});

export const useInvalidateTranscriptSpeakers = () => {
	const queryClient = useQueryClient();

	return (videoId: string) =>
		queryClient.invalidateQueries({
			queryKey: transcriptSpeakersQueryKey(videoId),
		});
};
