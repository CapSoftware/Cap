"use server";

import { getCurrentUser } from "@cap/database/auth/session";
import type { Video } from "@cap/web-domain";
import { completeDesktopSegmentsManifestAndQueue } from "@/lib/desktop-segments-recovery";

type FinalizeResult = Awaited<
	ReturnType<typeof completeDesktopSegmentsManifestAndQueue>
>;

const FAILURE_MESSAGES: Partial<Record<FinalizeResult["status"], string>> = {
	"not-found": "Video not found",
	"not-segmented": "Video is not a segmented recording",
	"missing-manifest": "Segment manifest not found",
	"invalid-manifest": "Segment manifest is invalid",
	"no-video-segments": "No video segments found",
	"manifest-changed": "Segment manifest changed while finalizing",
	"source-incomplete":
		"This recording has not finished uploading. Keep Cap open on the recording device to complete the upload. Uploaded files are retained.",
};

// Production builds replace a thrown server action error with a generic React
// error, so expected failures come back as values the share page can show.
export async function finalizeDesktopSegmentsRecording({
	videoId,
}: {
	videoId: Video.VideoId;
}): Promise<
	| { success: true; result: FinalizeResult }
	| { success: false; error: string }
> {
	const user = await getCurrentUser();
	if (!user) return { success: false, error: "Unauthorized" };

	const result = await completeDesktopSegmentsManifestAndQueue({
		videoId,
		userId: user.id,
	});

	const error = FAILURE_MESSAGES[result.status];
	if (error) return { success: false, error };

	return { success: true, result };
}
