import type { VideoMetadata } from "@cap/database/types";

export const cardMetadata = {
	customCreatedAt: "2026-10-01T00:00:00.000Z",
	customThumbnail: {
		file: "custom-a1.jpg",
		source: "frame",
		time: 12.5,
		updatedAt: "2026-10-02T00:00:00.000Z",
	},
} satisfies VideoMetadata;

export const fullVideoMetadata: VideoMetadata = {
	...cardMetadata,
	aiTitle: "AI title",
	summary: "AI summary",
	chapters: [{ title: "Chapter", start: 0 }],
	sourceName: "Window title",
	aiGenerationStatus: "COMPLETE",
};
