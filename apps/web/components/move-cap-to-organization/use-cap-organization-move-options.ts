"use client";

import type { Video } from "@cap/web-domain";
import { useQuery } from "@tanstack/react-query";
import { getCapOrganizationMoveOptions } from "@/actions/videos/move-to-organization";

export const capOrganizationMoveOptionsQueryKey = (videoId: Video.VideoId) =>
	["capOrganizationMoveOptions", videoId] as const;

export function useCapOrganizationMoveOptions(
	videoId: Video.VideoId,
	{
		enabled,
		staleTime = 5 * 60 * 1000,
	}: { enabled: boolean; staleTime?: number },
) {
	return useQuery({
		queryKey: capOrganizationMoveOptionsQueryKey(videoId),
		queryFn: () => getCapOrganizationMoveOptions(videoId),
		enabled,
		staleTime,
	});
}
