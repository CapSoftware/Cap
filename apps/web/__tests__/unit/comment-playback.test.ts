import { expect, it } from "vitest";
import { samePlayback } from "@/lib/comment-playback";

it("ignores leveling, thumbnails and owner changes while detecting edits", () => {
	const original = { outputKey: "alice/v1/original.mp4" };
	for (const updated of [
		{ ...original, audioLevelOutputKey: "louder.mp4" },
		{ ...original, thumbnailKey: "thumb.jpg" },
		{ outputKey: "bob/v1/original.mp4" },
	]) {
		expect(samePlayback("v1", original, updated)).toBe(true);
	}
	expect(samePlayback("v1", original, { outputKey: "bob/v1/edited.mp4" })).toBe(
		false,
	);
	expect(
		samePlayback("v1", original, { outputKey: "alice/v2/original.mp4" }),
	).toBe(false);
});

it("distinguishes legacy playback formats without explicit output keys", () => {
	const hls = { type: "MediaConvert" };
	expect(samePlayback("v1", hls, { type: "desktopMP4" })).toBe(false);
	expect(samePlayback("v1", hls, { ...hls, thumbnailKey: "new.jpg" })).toBe(
		true,
	);
});
