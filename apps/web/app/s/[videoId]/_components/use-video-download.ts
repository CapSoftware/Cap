"use client";

import type { Video } from "@cap/web-domain";
import { useCallback, useState } from "react";
import { toast } from "sonner";
import {
	getVideoDownloadInfo,
	type VideoDownloadVariant,
} from "@/actions/videos/download";
import { startBrowserDownload } from "@/lib/start-browser-download";

/** A refusal the server worded for people, safe to show as is. */
class DownloadRefusedError extends Error {}

const DOWNLOAD_FAILED = "Couldn't start the download. Try again.";

/**
 * Fetches a signed URL and saves it to disk, with a toast for the wait.
 *
 * Shared because downloads are offered from three places now: the editor's
 * own menu, the share page's "Manage Cap" menu, and the plain Download button
 * a space member sees on someone else's Cap.
 */
export function useVideoDownload(videoId: Video.VideoId) {
	const [isDownloading, setIsDownloading] = useState(false);

	const download = useCallback(
		(variant: VideoDownloadVariant) => {
			if (isDownloading) return;
			setIsDownloading(true);

			const run = async () => {
				const result = await getVideoDownloadInfo(videoId, variant);
				if (!result.success) {
					throw new DownloadRefusedError(result.error);
				}

				startBrowserDownload(result.downloadUrl);
			};

			const promise = run();
			toast.promise(promise, {
				loading: "Preparing download…",
				success: "Download started",
				// Network and runtime errors ("Failed to fetch") never reach the toast.
				error: (error) =>
					error instanceof DownloadRefusedError
						? error.message
						: DOWNLOAD_FAILED,
			});
			promise.catch(() => undefined).finally(() => setIsDownloading(false));
		},
		[videoId, isDownloading],
	);

	return { download, isDownloading };
}
