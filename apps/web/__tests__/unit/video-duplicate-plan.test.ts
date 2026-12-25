import {
	getDuplicateVideoSource,
	planVideoDuplicate,
} from "@cap/web-backend/src/Videos/duplicate";
import { describe, expect, it } from "vitest";

const prefix = "owner/video/";
const EDIT = `${prefix}.recording/outputs/edit-token`;
const RECORDING = `${prefix}.recording/outputs/generation/attempt`;

const PUBLISHED = [
	"result.mp4",
	"screenshot/screen-capture.jpg",
	"preview/animated-preview.gif",
	"transcription.vtt",
	"transcription.es.vtt",
	"thumbnail/custom-now.jpg",
];
const CAPTIONS = ["transcription.vtt", "transcription.es.vtt"];
const RECORDING_FILES = [
	"segments/manifest.json",
	"segments/video/init.mp4",
	"segments/video/segment_001.m4s",
	"segments/audio/segment_001.m4s",
	"raw-upload.mp4",
	"raw-upload.webm",
	"enhanced-audio.mp3",
	"transcription.edit.v3.json",
	"transcription.live.json",
	"translation-status/es.json",
	"screenshot/screen-capture.png",
	"thumbnail/custom-old.jpg",
	"a-file-added-later.mp4",
];
const ORIGINAL = "source/original.mp4";
const NEVER = [
	"comments/one/recording.webm",
	".recording/outputs/generation/attempt.mp4",
	".recording/outputs/edit-token/result.mp4",
];

type Job = { errorCode: string | null; updatedAt: Date };

const UPLOADED = new Date("2026-12-01T10:00:00Z");
const BEFORE = new Date("2026-12-01T09:59:00Z");
const AFTER = new Date("2026-12-01T10:01:00Z");

const copied = (
	source: { type: string; outputKey?: string; thumbnailKey?: string },
	hasSavedEdit: boolean,
	job?: Job,
	writtenAt: Date | undefined = AFTER,
	transcriptionStatus: string | null = null,
) => {
	const plan = planVideoDuplicate(
		{ id: "video", ownerId: "owner", source },
		{
			hasSavedEdit,
			job,
			metadata: { customThumbnail: { file: "custom-now.jpg" } },
			transcriptionStatus,
		},
	);
	const files = [...PUBLISHED, ...RECORDING_FILES, ORIGINAL, ...NEVER];
	return [
		...plan.publishedKeys,
		...files
			.map((name) => `${prefix}${name}`)
			.filter((key) => plan.copiesListedKey(key, writtenAt)),
	]
		.map((key) => key.slice(prefix.length))
		.sort();
};

describe("files of a duplicated video", () => {
	it.each([
		[
			"an edit with its own published file",
			{
				type: "desktopMP4",
				outputKey: `${EDIT}/result.mp4`,
				thumbnailKey: `${EDIT}/thumbnail.jpg`,
				previewKey: `${EDIT}/preview.gif`,
			},
			true,
		],
		[
			"an edit that is named only in the published file",
			{ type: "webMP4", outputKey: `${EDIT}/result.mp4` },
			false,
		],
		["an older desktop edit", { type: "desktopMP4" }, true],
		["an older web edit", { type: "webMP4" }, true],
		[
			"a recording that was replaced after its edit",
			{
				type: "desktopMP4",
				outputKey: `${prefix}.recording/outputs/reupload-1/result.mp4`,
			},
			true,
		],
	])("takes only the published files of %s", (_name, source, hasSavedEdit) => {
		expect(
			copied(source, hasSavedEdit, {
				errorCode: "output-replaced",
				updatedAt: UPLOADED,
			}),
		).toEqual([...PUBLISHED].sort());
	});

	it("takes the kept original along when only that tells of an edit", () => {
		for (const type of ["desktopMP4", "webMP4"])
			expect(copied({ type }, false)).toEqual(
				[...PUBLISHED, ...RECORDING_FILES, ORIGINAL].sort(),
			);
	});

	it.each<[string, { type: string; outputKey?: string }, string]>([
		[
			"was uploaded again",
			{
				type: "desktopMP4",
				outputKey: `${prefix}.recording/outputs/reupload-1/result.mp4`,
			},
			"output-replaced",
		],
		["has a replaced result.mp4", { type: "webMP4" }, "output-replaced"],
		["is being deleted", { type: "desktopMP4" }, "video-deleting"],
	])(
		"takes only the published files when a recording %s",
		(_name, source, errorCode) => {
			expect(copied(source, false, { errorCode, updatedAt: UPLOADED })).toEqual(
				[...PUBLISHED].sort(),
			);
		},
	);

	it.each([
		["older than the upload", BEFORE, "COMPLETE", []],
		["newer than the upload", AFTER, null, CAPTIONS],
		["without a time, transcribed", null, "COMPLETE", ["transcription.vtt"]],
		["without a time, not transcribed", null, null, []],
	])(
		"takes captions of a new upload that are %s: %s %s",
		(_name, writtenAt, status, captions) => {
			const plan = planVideoDuplicate(
				{
					id: "video",
					ownerId: "owner",
					source: {
						type: "desktopMP4",
						outputKey: `${prefix}.recording/outputs/reupload-1/result.mp4`,
					},
				},
				{
					hasSavedEdit: false,
					job: { errorCode: "output-replaced", updatedAt: UPLOADED },
					metadata: null,
					transcriptionStatus: status,
				},
			);
			expect(
				CAPTIONS.filter((name) =>
					plan.copiesListedKey(`${prefix}${name}`, writtenAt ?? undefined),
				),
			).toEqual(captions);
		},
	);

	it("takes the original of a failed edit along with the recording", () => {
		for (const job of [
			undefined,
			{ errorCode: null, updatedAt: UPLOADED },
			{ errorCode: "retry-exhausted", updatedAt: UPLOADED },
		]) {
			const files = copied(
				{ type: "desktopMP4", outputKey: `${RECORDING}.mp4` },
				false,
				job,
			);
			expect(files).toContain(ORIGINAL);
			expect(files).toContain("raw-upload.mp4");
			expect(files.filter((name) => name.startsWith("segments/"))).toEqual([]);
		}
	});

	it.each(["desktopSegments", "MediaConvert", "local"])(
		"keeps every file of a %s video",
		(type) => {
			for (const job of [
				undefined,
				{ errorCode: "video-deleting", updatedAt: UPLOADED },
			])
				expect(copied({ type }, false, job)).toEqual(
					[...PUBLISHED, ...RECORDING_FILES, ORIGINAL].sort(),
				);
		},
	);

	it("points a duplicate at its own result file", () => {
		const video = { id: "video", ownerId: "owner" };
		expect(
			getDuplicateVideoSource({
				...video,
				source: { type: "webMP4", outputKey: `${EDIT}/result.mp4` },
			}),
		).toEqual({ type: "webMP4" });
		const source = { type: "desktopSegments" };
		expect(getDuplicateVideoSource({ ...video, source })).toBe(source);
	});
});
