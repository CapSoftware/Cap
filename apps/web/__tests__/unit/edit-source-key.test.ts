import { describe, expect, it } from "vitest";
import {
	getEditSourceKey,
	getShownFilmSourceKey,
	isEditSourceKey,
	isEditSourceObjectKey,
} from "@/lib/video-edit-processing";

const video = { ownerId: "owner", videoId: "video" };

describe("edit source keys", () => {
	it.each([
		getEditSourceKey("owner", "video"),
		getShownFilmSourceKey("owner", "video", "0a1b2c"),
	])("knows %s", (rawFileKey) => {
		expect(isEditSourceKey({ ...video, rawFileKey })).toBe(true);
		expect(isEditSourceObjectKey(rawFileKey)).toBe(true);
	});

	it.each([
		null,
		undefined,
		"",
		"owner/video/raw-upload.mp4",
		"owner/video/source/film-.mp4",
		"owner/video/source/film-0a.webm",
		"owner/video/source/film-0a.mp4/original.mp4",
		"owner/video/source/other.mp4",
		"owner/other/source/original.mp4",
		"other/video/source/original.mp4",
	])("does not take %s for one", (rawFileKey) => {
		expect(isEditSourceKey({ ...video, rawFileKey })).toBe(false);
	});
});
