"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { videos } from "@cap/database/schema";
import { Storage } from "@cap/web-backend";
import type { Video } from "@cap/web-domain";
import { eq, sql } from "drizzle-orm";
import { Option } from "effect";
import { revalidatePath } from "next/cache";
import {
	getEditTranscriptFingerprint,
	readOriginalEditTranscript,
} from "@/lib/edit-transcript-current";
import { runPromise } from "@/lib/server";
import {
	getSpeakerNamesForTranscript,
	getSpeakerOrder,
	isSpeakerId,
	MAX_SPEAKER_NAME_LENGTH,
	type StoredSpeakerNames,
	setSpeakerName,
} from "@/lib/transcript-speakers";
import { decodeStorageVideo } from "@/lib/video-storage";

export async function updateSpeakerName(
	videoId: Video.VideoId,
	speaker: string,
	name: string,
): Promise<{ success: boolean; message: string }> {
	const user = await getCurrentUser();

	if (!user || !videoId || !isSpeakerId(speaker) || typeof name !== "string") {
		return { success: false, message: "Missing required data" };
	}

	if (name.trim().length > MAX_SPEAKER_NAME_LENGTH) {
		return {
			success: false,
			message: `Speaker names can be at most ${MAX_SPEAKER_NAME_LENGTH} characters`,
		};
	}

	const [video] = await db()
		.select()
		.from(videos)
		.where(eq(videos.id, videoId));

	if (!video) return { success: false, message: "Video not found" };

	if (video.ownerId !== user.id) {
		return {
			success: false,
			message: "You don't have permission to edit this transcript",
		};
	}

	try {
		const [bucket] = await Storage.getAccessForVideo(
			decodeStorageVideo(video),
		).pipe(runPromise);
		const transcript = await readOriginalEditTranscript(video, async (key) => {
			const object = await bucket.getObject(key).pipe(runPromise);
			return Option.isSome(object) ? object.value : null;
		});
		if (!transcript || !getSpeakerOrder(transcript.words).includes(speaker)) {
			return { success: false, message: "Speaker not found" };
		}

		await db().transaction(async (tx) => {
			const [current] = await tx
				.select({ metadata: videos.metadata })
				.from(videos)
				.where(eq(videos.id, videoId))
				.for("update");
			const fingerprint = getEditTranscriptFingerprint(transcript);
			const stored: StoredSpeakerNames = {
				transcript: fingerprint,
				names: setSpeakerName(
					getSpeakerNamesForTranscript(
						current?.metadata?.speakerNames,
						fingerprint,
					),
					speaker,
					name,
				),
			};

			await tx
				.update(videos)
				.set({
					metadata: sql`JSON_SET(COALESCE(${videos.metadata}, JSON_OBJECT()), '$.speakerNames', CAST(${JSON.stringify(stored)} AS JSON))`,
					updatedAt: sql`${videos.updatedAt}`,
				})
				.where(eq(videos.id, videoId));
		});

		revalidatePath(`/s/${videoId}`);

		return { success: true, message: "Speaker name updated" };
	} catch (error) {
		console.error("Error updating speaker name:", {
			error: error instanceof Error ? error.message : error,
			videoId,
			userId: user.id,
		});
		return { success: false, message: "Failed to update speaker name" };
	}
}
