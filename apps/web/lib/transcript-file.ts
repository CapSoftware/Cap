import type { videos } from "@cap/database/schema";
import { Storage } from "@cap/web-backend";
import { Effect, Option } from "effect";
import { runPromise } from "@/lib/server";
import { decodeStorageVideo } from "@/lib/video-storage";

/** False only when storage says the file is not there, or it is blank; any other storage error rejects. */
export function transcriptFileExists(
	video: typeof videos.$inferSelect,
): Promise<boolean> {
	return Effect.gen(function* () {
		const [bucket] = yield* Storage.getAccessForVideo(
			decodeStorageVideo(video),
		);
		const transcript = yield* bucket.getObject(
			`${video.ownerId}/${video.id}/transcription.vtt`,
		);
		return Option.exists(transcript, (content) => content.trim() !== "");
	}).pipe(runPromise);
}
