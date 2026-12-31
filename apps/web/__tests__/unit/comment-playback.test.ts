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

it("allows a first processing job while the same segments are playing", () => {
	const segments = { type: "desktopSegments" };
	const generation = "94a7ddd3-0021-4000-a882-d95ddce9ad53";
	expect(samePlayback("v1", segments, segments, null, generation)).toBe(true);
	expect(samePlayback("v1", segments, segments, generation, null)).toBe(false);
	expect(
		samePlayback("v1", segments, { type: "desktopMP4" }, null, generation),
	).toBe(false);
});

it("keeps segment timestamps through publication of the recording's own MP4", () => {
	const segments = { type: "desktopSegments" };
	const published = {
		type: "desktopMP4",
		outputKey:
			"alice/v1/.recording/outputs/94a7ddd3-0021-4000-a882-d95ddce9ad53/attempt-1.mp4",
	};
	const generation = "94a7ddd3-0021-4000-a882-d95ddce9ad53";
	const replacement = "af6e6f3b-40f7-4dd4-a8ad-df8a149195ac";
	expect(samePlayback("v1", segments, published, generation, generation)).toBe(
		true,
	);
	expect(samePlayback("v1", segments, published)).toBe(false);
	expect(
		samePlayback("v1", segments, published, replacement, replacement),
	).toBe(false);
	expect(samePlayback("v1", segments, published, replacement, generation)).toBe(
		false,
	);
	expect(samePlayback("v1", segments, segments, generation, replacement)).toBe(
		false,
	);
	expect(samePlayback("v1", segments, segments, generation, generation)).toBe(
		true,
	);
	expect(samePlayback("v1", published, segments)).toBe(false);
	for (const outputKey of [
		"alice/v2/.recording/outputs/94a7ddd3-0021-4000-a882-d95ddce9ad53/attempt-1.mp4",
		"alice/v1/.recording/outputs/edit-operation/result.mp4",
		"alice/v1/.recording/outputs/reupload-id/result.mp4",
		"alice/v1/.recording/outputs/94a7ddd3-0021-4000-a882-d95ddce9ad53/attempt-1.mp4.bak",
		undefined,
	]) {
		expect(
			samePlayback(
				"v1",
				segments,
				{ ...published, outputKey },
				generation,
				generation,
			),
		).toBe(false);
	}
});
