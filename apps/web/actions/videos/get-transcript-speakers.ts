"use server";

import { db } from "@cap/database";
import { videos } from "@cap/database/schema";
import { provideOptionalAuth, Storage, VideosPolicy } from "@cap/web-backend";
import type { Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { Effect, Exit, Option } from "effect";
import { readTranscriptSpeakers } from "@/lib/edit-transcript-current";
import * as EffectRuntime from "@/lib/server";
import { runPromise } from "@/lib/server";
import type { TranscriptSpeakers } from "@/lib/transcript-speakers";
import { decodeStorageVideo } from "@/lib/video-storage";

export async function getTranscriptSpeakers(
	videoId: Video.VideoId,
): Promise<TranscriptSpeakers | null> {
	if (!videoId) return null;

	const exit = await Effect.gen(function* () {
		const videosPolicy = yield* VideosPolicy;
		const [video] = yield* Effect.promise(() =>
			db().select().from(videos).where(eq(videos.id, videoId)),
		);

		if (video) {
			yield* videosPolicy.canViewLoaded(
				video,
				Option.fromNullable(video.password),
			);
		}

		return video;
	}).pipe(provideOptionalAuth, EffectRuntime.runPromiseExit);

	if (Exit.isFailure(exit) || !exit.value) return null;

	const video = exit.value;
	if (video.transcriptionStatus !== "COMPLETE") return null;

	try {
		const [bucket] = await Storage.getAccessForVideo(
			decodeStorageVideo(video),
		).pipe(runPromise);
		return await readTranscriptSpeakers(video, async (key) => {
			const object = await bucket.getObject(key).pipe(runPromise);
			return Option.isSome(object) ? object.value : null;
		});
	} catch (error) {
		console.error("[getTranscriptSpeakers] Failed to load speakers", {
			error: error instanceof Error ? error.message : error,
			videoId,
		});
		return null;
	}
}
