"use client";

import type { Video } from "@cap/web-domain";
import { useQuery } from "@tanstack/react-query";
import { videoStatusQueryOptions } from "@/lib/video-status-query";

const RETRY_INTERVAL_MS = 5000;

export function TranscriptionRequest({ videoId }: { videoId: Video.VideoId }) {
	useQuery({
		...videoStatusQueryOptions(videoId),
		refetchInterval: (query) =>
			query.state.data?.transcriptionWaiting ? RETRY_INTERVAL_MS : false,
	});

	return null;
}
