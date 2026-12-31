import { expect, it } from "vitest";
import { playbackKey, samePlayback } from "@/lib/comment-playback";

it("ignores leveling, thumbnails and owner changes while detecting edits", () => {
	const original = { outputKey: "alice/v1/original.mp4" };
	for (const updated of [
		{ ...original, audioLevelOutputKey: "louder.mp4" },
		{ ...original, thumbnailKey: "thumb.jpg" },
		{ outputKey: "bob/v1/original.mp4" },
	]) {
		expect(
			samePlayback("v1", playbackKey(original), playbackKey(updated)),
		).toBe(true);
	}
	expect(samePlayback("v1", original.outputKey, "bob/v1/edited.mp4")).toBe(
		false,
	);
	expect(samePlayback("v1", original.outputKey, "alice/v2/original.mp4")).toBe(
		false,
	);
});
