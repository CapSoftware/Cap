import { db, drivePublicationStorageDb } from "@cap/database";
import { videoEdits, videos } from "@cap/database/schema";
import type { Storage } from "@cap/web-backend/src/Storage/index";
import { DrivePublicationStorage } from "@cap/web-backend/src/Storage/publication";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { getEditTranscriptObjectKey } from "@/lib/edit-transcript";
import { encryptEditTranscriptObject } from "@/lib/edit-transcript-storage";
import {
	canUseSegments,
	matchesTranscriptionSource,
} from "@/lib/transcription-source";
import { runWorkflowPromise } from "@/lib/workflow-runtime";

export async function publishTranscription(
	video: typeof videos.$inferSelect,
	bucket: Effect.Effect.Success<
		ReturnType<typeof Storage.getAccessForVideo>
	>[0],
	transcription: { vtt: string; editTranscript: string },
	mode: "workflow" | "live",
) {
	const { id: videoId, ownerId: userId } = video;
	// Both writers use the same object keys, so a status check after uploading
	// would be too late to protect a replacement's captions.
	return db().transaction(async (tx) => {
		const [current] = await tx
			.select()
			.from(videos)
			.where(eq(videos.id, video.id))
			.for("update");
		if (
			!current ||
			current.transcriptionStatus !== (mode === "live" ? null : "PROCESSING") ||
			(mode === "live" &&
				(current.metadata?.liveTranscript?.status !== "active" ||
					!canUseSegments(current))) ||
			!matchesTranscriptionSource(current, video)
		)
			return false;
		// Drive files survive a rollback. Their IDs and token leases must commit
		// independently, and each retry must see other workers’ commits.
		const publish = <A, E>(write: Effect.Effect<A, E>) =>
			runWorkflowPromise(
				bucket.provider === "googleDrive"
					? Effect.provideService(
							write,
							DrivePublicationStorage,
							drivePublicationStorageDb(),
						)
					: write,
			);
		await bucket
			.putObject(`${userId}/${videoId}/transcription.vtt`, transcription.vtt, {
				contentType: "text/vtt",
			})
			.pipe(publish);

		// The word transcript must always describe the ORIGINAL media. This pass ran
		// against whatever media is current, so it may only be persisted while the
		// video is un-edited; edited videos keep (or backfill) their own transcript.
		const [edit] = await tx
			.select({ videoId: videoEdits.videoId })
			.from(videoEdits)
			.where(eq(videoEdits.videoId, videoId));

		if (edit) {
			console.log(
				`[transcribe] Skipping edit transcript write for edited video ${videoId}`,
			);
		} else {
			await bucket
				.putObject(
					getEditTranscriptObjectKey(userId, videoId),
					encryptEditTranscriptObject(
						transcription.editTranscript,
						userId,
						videoId,
					),
					{ contentType: "application/octet-stream" },
				)
				.pipe(publish);
		}

		const clearInvalidation =
			!edit && current.metadata?.editTranscriptInvalidated;
		const metadata = { ...current.metadata };
		delete metadata.liveTranscript;
		if (clearInvalidation) delete metadata.editTranscriptInvalidated;
		await tx
			.update(videos)
			.set({
				transcriptionStatus: "COMPLETE",
				...(current.metadata?.liveTranscript || clearInvalidation
					? { metadata }
					: {}),
			})
			.where(eq(videos.id, videoId));
		return true;
	});
}
