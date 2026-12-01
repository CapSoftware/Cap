import "server-only";

import { createHash } from "node:crypto";
import { db } from "@cap/database";
import { videoEdits, type videos } from "@cap/database/schema";
import { eq } from "drizzle-orm";
import {
	type EditTranscript,
	getEditTranscriptObjectKey,
	parseEditTranscript,
	remapEditTranscriptThroughSpec,
	serializeEditTranscript,
} from "@/lib/edit-transcript";
import { decryptEditTranscriptObject } from "@/lib/edit-transcript-storage";
import {
	getSpeakerNamesForTranscript,
	getSpeakerOrder,
	getSpeakerTurns,
	type TranscriptSpeakers,
} from "@/lib/transcript-speakers";

export function getEditTranscriptFingerprint(transcript: EditTranscript) {
	return createHash("sha256")
		.update(serializeEditTranscript(transcript))
		.digest("hex")
		.slice(0, 32);
}

function isDurationCurrent(durationMs: number, expectedSeconds: number) {
	return Math.abs(durationMs - Math.round(expectedSeconds * 1000)) <= 250;
}

export async function readOriginalEditTranscript(
	video: Pick<typeof videos.$inferSelect, "id" | "ownerId">,
	readObject: (key: string) => Promise<string | null>,
): Promise<EditTranscript | null> {
	const content = await readObject(
		getEditTranscriptObjectKey(video.ownerId, video.id),
	);
	const decrypted = content
		? decryptEditTranscriptObject(content, video.ownerId, video.id)
		: null;
	return decrypted ? parseEditTranscript(decrypted) : null;
}

/**
 * Stored words always describe the ORIGINAL media, so for edited videos they
 * are checked against the edit spec's source duration and remapped onto the
 * current output timeline.
 */
export async function projectEditTranscriptToCurrentOutput(
	video: Pick<typeof videos.$inferSelect, "id" | "duration">,
	transcript: EditTranscript,
): Promise<EditTranscript | null> {
	const [edit] = await db()
		.select({ editSpec: videoEdits.editSpec })
		.from(videoEdits)
		.where(eq(videoEdits.videoId, video.id));

	if (!edit?.editSpec) {
		return isDurationCurrent(transcript.durationMs, video.duration ?? 0)
			? transcript
			: null;
	}

	return isDurationCurrent(transcript.durationMs, edit.editSpec.sourceDuration)
		? remapEditTranscriptThroughSpec(transcript, edit.editSpec)
		: null;
}

export async function readCurrentEditTranscript(
	video: Pick<typeof videos.$inferSelect, "id" | "ownerId" | "duration">,
	readObject: (key: string) => Promise<string | null>,
): Promise<EditTranscript | null> {
	const transcript = await readOriginalEditTranscript(video, readObject);
	return transcript
		? projectEditTranscriptToCurrentOutput(video, transcript)
		: null;
}

/**
 * Speakers are numbered by first appearance in the ORIGINAL transcript so a
 * label stays the same after cuts remove a speaker's first words.
 */
export async function readTranscriptSpeakers(
	video: Pick<
		typeof videos.$inferSelect,
		"id" | "ownerId" | "duration" | "metadata"
	>,
	readObject: (key: string) => Promise<string | null>,
): Promise<TranscriptSpeakers | null> {
	const original = await readOriginalEditTranscript(video, readObject);
	if (!original) return null;

	const speakers = getSpeakerOrder(original.words);
	if (speakers.length === 0) return null;

	const current = await projectEditTranscriptToCurrentOutput(video, original);
	if (!current) return null;

	return {
		speakers,
		turns: getSpeakerTurns(current.words),
		names: getSpeakerNamesForTranscript(
			video.metadata?.speakerNames,
			getEditTranscriptFingerprint(original),
		),
	};
}
