import { db } from "@cap/database";
import * as Db from "@cap/database/schema";
import { Video } from "@cap/web-domain";
import { and, eq } from "drizzle-orm";
import { Hono } from "hono";
import { z } from "zod";
import {
	DESKTOP_RECORDING_RETRY_EXHAUSTED,
	DesktopRecordingSourceBlockedError,
	SourceCommitPendingError,
} from "@/lib/desktop-recording-jobs";
import {
	validateDesktopRecordingRequest,
	verifyDesktopRecordingUpload,
} from "@/lib/desktop-recording-upload-status";
import { recordingVerificationSchema } from "@/lib/desktop-recording-verification";
import { queueDesktopSegmentsFinalization } from "@/lib/desktop-segments-finalization";
import { zValidator } from "@/utils/zod-validator";
import { withAuth } from "../../utils";

export const app = new Hono().post(
	"/",
	withAuth,
	zValidator(
		"json",
		z.object({
			videoId: z.string(),
			verification: recordingVerificationSchema.optional(),
		}),
	),
	async (c) => {
		const user = c.get("user");
		const { videoId: videoIdRaw, verification } = c.req.valid("json");
		const videoId = Video.VideoId.make(videoIdRaw);

		const [video] = await db()
			.select()
			.from(Db.videos)
			.where(and(eq(Db.videos.id, videoId), eq(Db.videos.ownerId, user.id)));

		if (!video) {
			return c.json({ error: "Video not found" }, 404);
		}

		if (
			video.source?.type !== "desktopMP4" &&
			video.source?.type !== "desktopSegments"
		) {
			return c.json({ error: "Video is not a desktop recording" }, 400);
		}

		try {
			if (verification) {
				const receipt =
					video.source.type === "desktopMP4"
						? await verifyDesktopRecordingUpload(video, verification)
						: null;
				if (receipt) {
					return c.json({
						success: true,
						status: "verified",
						verification: receipt,
					});
				}
				await validateDesktopRecordingRequest(video, verification);
			}
			const status = await queueDesktopSegmentsFinalization({
				videoId,
				userId: user.id,
				verification,
			});
			return c.json({ success: true, status });
		} catch (error) {
			if (error instanceof DesktopRecordingSourceBlockedError) {
				// Released desktop clients discard the upload proof on "reupload-required".
				// A new Drive upload then starts a fresh processing job with a full retry budget.
				if (
					error.code === DESKTOP_RECORDING_RETRY_EXHAUSTED ||
					error.code === "processing-budget-exhausted"
				) {
					return c.json(
						{
							success: false,
							status: "processing-paused",
							code: error.code,
							error:
								"Processing paused. Please retain the local recording and contact support.",
						},
						409,
					);
				}
				return c.json(
					{
						success: false,
						status: "reupload-required",
						code: error.code,
						error: error.message,
					},
					409,
				);
			}
			c.header("Retry-After", "5");
			if (error instanceof SourceCommitPendingError) {
				return c.json(
					{ success: false, status: error.code, error: error.message },
					verification ? 202 : 503,
				);
			}
			console.error("[recording-complete] Finalization unavailable:", error);
			return c.json(
				{
					success: false,
					error:
						"Recording verification is unavailable; retain the local recording. Processing will retry automatically.",
				},
				503,
			);
		}
	},
);
