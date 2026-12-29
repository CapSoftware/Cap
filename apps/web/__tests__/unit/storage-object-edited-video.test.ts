import { CurrentUser, Video } from "@cap/web-domain";
import { Effect, Option } from "effect";
import { NextRequest } from "next/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	viewer: null as string | null,
	edits: [] as { videoId: string }[],
	jobs: [] as { errorCode?: string | null; updatedAt?: Date }[],
	writtenAt: undefined as Date | undefined,
	jobsFail: false,
	editsFail: false,
	editReads: 0,
	original: false,
	headFails: false,
	heads: 0,
	member: false,
	password: null as string | null,
	knownPasswords: [] as string[],
	read: vi.fn(),
	internal: vi.fn(),
	token: null as { videoId: string; key: string } | null,
	video: {} as Record<string, unknown>,
}));

vi.mock("@cap/database", async () => {
	const { videoProcessingJobs } = await import("@cap/database/schema");
	return {
		db: () => ({
			select: () => ({
				from: (table: unknown) => ({
					where: () => ({
						limit: async () => {
							mocks.editReads++;
							const job = table === videoProcessingJobs;
							if (job ? mocks.jobsFail : mocks.editsFail)
								throw new Error("database unavailable");
							return job ? mocks.jobs : mocks.edits;
						},
					}),
				}),
			}),
		}),
	};
});
vi.mock("@cap/web-backend", async () => {
	const { Effect, Option } = await import("effect");
	const { buildCanViewLoaded } = await import(
		"../../../../packages/web-backend/src/Videos/VideosPolicy"
	);
	const policy = {
		repo: {
			getById: () => Effect.succeed(Option.none()),
			hasViewerGrant: () => Effect.succeed(false),
			isLinkOpenToAnyone: () => Effect.succeed(false),
		},
		orgsRepo: {
			membershipForVideo: () =>
				Effect.succeed(mocks.member ? [{ membershipId: "member" }] : []),
			allowedEmailDomain: () => Effect.succeed(Option.none<string>()),
		},
		spacesRepo: {
			membershipForVideo: () => Effect.succeed(Option.none()),
			passwordsForVideo: () => Effect.succeed([]),
		},
	};
	return {
		attachmentContentDisposition: (name: string) => name,
		provideOptionalAuth: (effect: Effect.Effect<unknown>) => {
			const unlocked = Effect.provideService(
				effect,
				Video.VideoPasswordAttachment,
				{ passwords: mocks.knownPasswords },
			);
			return mocks.viewer
				? Effect.provideService(unlocked, CurrentUser, {
						id: mocks.viewer,
						email: "viewer@example.test",
					} as never)
				: unlocked;
		},
		Storage: {
			getAccessForVideo: () =>
				Effect.succeed([
					{
						getObject: () => Effect.succeed(Option.none()),
						headObject: (key: string) => {
							mocks.heads++;
							return mocks.headFails
								? Effect.fail({ $metadata: { httpStatusCode: 503 } })
								: (mocks.original &&
											key === "owner/video/source/original.mp4") ||
										key.endsWith(".vtt")
									? Effect.succeed({
											ContentLength: 10,
											LastModified: mocks.writtenAt,
										})
									: Effect.fail({
											cause: { $metadata: { httpStatusCode: 404 } },
										});
						},
						getObjectResponse: mocks.read,
						getInternalDownload: mocks.internal,
					},
				]),
		},
		Videos: Effect.succeed({
			getByIdForViewing: () =>
				buildCanViewLoaded(
					policy,
					mocks.video as never,
					Option.fromNullable(mocks.password),
				).pipe(Effect.as(Option.some([mocks.video]))),
		}),
		VideosRepo: Effect.succeed({
			getById: () => Effect.succeed(Option.some([mocks.video])),
		}),
		verifyStorageObjectToken: () => mocks.token,
	};
});
vi.mock("@cap/env", () => ({
	serverEnv: () => ({ MEDIA_SERVER_WEBHOOK_SECRET: "test-media-secret" }),
}));
vi.mock("@/lib/server", async () => {
	const { Effect } = await import("effect");
	return { runPromise: Effect.runPromise };
});
vi.mock("@/lib/shareable-link-quota", () => ({
	isVideoLockedByShareableLinkLimit: async () => false,
}));
vi.mock("@/lib/free-plan-measure", () => ({
	isVideoOverFreePlanDuration: async () => false,
	recordFreePlanOverLength: async () => false,
}));
vi.mock("@/lib/free-plan-measure-probe", () => ({
	firstViewDecision: async () => "play",
}));
vi.mock("@/utils/helpers", () => ({ CACHE_CONTROL_HEADERS: {} }));

import { GET } from "@/app/api/storage/object/route";

const EDIT = "owner/video/.recording/outputs/edit-token";
const editedSource = {
	type: "desktopMP4",
	outputKey: `${EDIT}/result.mp4`,
	thumbnailKey: `${EDIT}/thumbnail.jpg`,
	previewKey: `${EDIT}/preview.gif`,
};

const get = (name: string, init?: { headers: Record<string, string> }) =>
	GET(
		new NextRequest(
			`https://cap.test/api/storage/object?videoId=video&key=${encodeURIComponent(name.startsWith("owner/") ? name : `owner/video/${name}`)}&token=t`,
			init,
		),
	);

const RECORDING_FILES = [
	"segments/manifest.json",
	"segments/video/init.mp4",
	"segments/video/segment_001.m4s",
	"segments/audio/segment_001.m4s",
	"raw-upload.mp4",
	"raw-upload.webm",
	"enhanced-audio.mp3",
	"combined-source/stream.m3u8",
	"transcription.live.json",
	"thumbnail/custom-old.jpg",
	"a-file-added-later.mp4",
];

const UPLOADED = new Date("2026-12-01T10:00:00Z");
const BEFORE = new Date("2026-12-01T09:59:00Z");
const AFTER = new Date("2026-12-01T10:01:00Z");

const PUBLISHED_FILES = [
	"result.mp4",
	"screenshot/screen-capture.jpg",
	"preview/animated-preview.gif",
	"transcription.vtt",
	"transcription.es.vtt",
	"transcription.pt-BR.vtt",
	"comments/one/recording.webm",
	"thumbnail/custom-now.jpg",
];

describe("storage object route for edited videos", () => {
	beforeEach(() => {
		mocks.viewer = null;
		mocks.edits = [];
		mocks.jobs = [];
		mocks.writtenAt = AFTER;
		mocks.jobsFail = false;
		mocks.editsFail = false;
		mocks.editReads = 0;
		mocks.original = false;
		mocks.headFails = false;
		mocks.heads = 0;
		mocks.member = false;
		mocks.password = null;
		mocks.knownPasswords = [];
		mocks.token = null;
		mocks.read
			.mockReset()
			.mockImplementation(() => Effect.succeed(new Response("bytes")));
		mocks.internal
			.mockReset()
			.mockReturnValue(Effect.succeed({ url: "https://drive.test" }));
		mocks.video = {
			id: "video",
			ownerId: "owner",
			orgId: "team",
			public: true,
			source: editedSource,
			metadata: Option.some({ customThumbnail: { file: "custom-now.jpg" } }),
		};
	});

	describe.each([
		["an edit with its own published file", editedSource, {}],
		[
			"an older edit that replaced result.mp4",
			{ type: "desktopMP4" },
			{ edits: [{ videoId: "video" }] },
		],
		[
			"a duplicate of an edited video",
			{ type: "desktopMP4" },
			{ original: true },
		],
		[
			"a recording that was uploaded again",
			{
				type: "desktopMP4",
				outputKey: "owner/video/.recording/outputs/reupload-1/result.mp4",
			},
			{ jobs: [{ errorCode: "output-replaced", updatedAt: UPLOADED }] },
		],
		[
			"a recording with a replaced result.mp4",
			{ type: "desktopMP4" },
			{ jobs: [{ errorCode: "output-replaced" }] },
		],
		[
			"a recording that is being deleted",
			{ type: "desktopMP4" },
			{ jobs: [{ errorCode: "video-deleting" }] },
		],
	])("%s", (_name, source, state) => {
		beforeEach(() => {
			mocks.video.source = source;
			Object.assign(mocks, state);
		});

		it.each(RECORDING_FILES)("does not give a viewer %s", async (name) => {
			expect((await get(name)).status).toBe(404);
			mocks.viewer = "somebody-else";
			expect((await get(name)).status).toBe(404);
			expect(mocks.read).not.toHaveBeenCalled();
		});

		it.each(PUBLISHED_FILES)("gives a viewer %s", async (name) => {
			expect((await get(name)).status).toBe(200);
		});

		it("gives a member of the team the published files only", async () => {
			mocks.video.public = false;
			mocks.viewer = "team-member";
			expect((await get("result.mp4")).status).toBe(404);
			mocks.member = true;
			expect((await get("result.mp4")).status).toBe(200);
			expect((await get("segments/video/segment_001.m4s")).status).toBe(404);
			expect((await get("raw-upload.mp4")).status).toBe(404);
		});

		it("gives a viewer with the password the published files only", async () => {
			mocks.password = "hash";
			expect((await get("result.mp4")).status).toBe(500);
			mocks.knownPasswords = ["hash"];
			expect((await get("result.mp4")).status).toBe(200);
			expect((await get("segments/video/segment_001.m4s")).status).toBe(404);
			expect((await get("raw-upload.mp4")).status).toBe(404);
		});

		it("keeps the recording files open to the owner", async () => {
			mocks.viewer = "owner";
			expect((await get("segments/video/segment_001.m4s")).status).toBe(200);
		});

		it("keeps a file open to a token made for it", async () => {
			const key = "owner/video/segments/video/segment_001.m4s";
			mocks.token = { videoId: "video", key };
			expect((await get(key)).status).toBe(200);
		});

		it("keeps the recording files open to the media server", async () => {
			const response = await get("segments/video/segment_001.m4s", {
				headers: {
					"x-cap-internal-download": "1",
					"x-media-server-secret": "test-media-secret",
				},
			});
			expect(response.status).toBe(200);
			expect(mocks.internal).toHaveBeenCalled();
		});
	});

	it.each([
		editedSource.outputKey,
		editedSource.thumbnailKey,
		editedSource.previewKey,
	])("gives a viewer the published %s", async (key) => {
		expect((await get(key)).status).toBe(200);
		expect(mocks.editReads).toBe(0);
	});

	describe("captions of a recording that was uploaded again", () => {
		const captions = [
			"transcription.vtt",
			"transcription.es.vtt",
			"transcription.pt-BR.vtt",
		];
		beforeEach(() => {
			mocks.video.source = {
				type: "desktopMP4",
				outputKey: "owner/video/.recording/outputs/reupload-1/result.mp4",
			};
			mocks.video.transcriptionStatus = Option.some("COMPLETE");
			mocks.jobs = [{ errorCode: "output-replaced", updatedAt: UPLOADED }];
		});

		it.each(captions)("gives a viewer %s once it is new", async (name) => {
			mocks.writtenAt = BEFORE;
			expect((await get(name)).status).toBe(404);
			mocks.writtenAt = UPLOADED;
			expect((await get(name)).status).toBe(404);
			mocks.writtenAt = AFTER;
			expect((await get(name)).status).toBe(200);
		});

		it("keeps them open to the owner and the film to everybody", async () => {
			mocks.writtenAt = BEFORE;
			expect((await get("result.mp4")).status).toBe(200);
			mocks.viewer = "owner";
			for (const name of captions) expect((await get(name)).status).toBe(200);
		});

		it.each([
			["COMPLETE", [200, 404, 404]],
			["NO_AUDIO", [404, 404, 404]],
			[null, [404, 404, 404]],
		])("goes by the status %s without a file time", async (status, answers) => {
			mocks.writtenAt = undefined;
			mocks.video.transcriptionStatus = Option.fromNullable(status);
			const got = [];
			for (const name of captions) got.push((await get(name)).status);
			expect(got).toEqual(answers);
		});

		it("answers with an error when the time of the upload is unknown", async () => {
			mocks.jobsFail = true;
			expect((await get("transcription.vtt")).status).toBe(500);
			expect((await get("result.mp4")).status).toBe(200);
		});

		it.each([editedSource, { type: "desktopMP4" }, { type: "webMP4" }])(
			"does not ask about other recordings: %o",
			async (source) => {
				mocks.video.source = source;
				mocks.writtenAt = BEFORE;
				for (const name of captions) expect((await get(name)).status).toBe(200);
				expect([mocks.editReads, mocks.heads]).toEqual([0, 0]);
			},
		);
	});

	it.each(["comments/../segments/video/init.mp4", "comments//file.mp4"])(
		"does not follow %s",
		async (name) => {
			expect((await get(name)).status).toBe(404);
		},
	);

	it.each([
		{ type: "desktopSegments" },
		{ type: "desktopMP4" },
		{
			type: "desktopMP4",
			outputKey: "owner/video/.recording/outputs/recording/one.mp4",
		},
		{ type: "webMP4" },
		{ type: "MediaConvert" },
		{ type: "local" },
	])("leaves a video that was never edited as it was: %o", async (source) => {
		mocks.video.source = source;
		for (const jobs of [[], [{ errorCode: null }], [{ errorCode: "other" }]]) {
			mocks.jobs = jobs;
			for (const name of RECORDING_FILES)
				expect((await get(name)).status).toBe(200);
		}
	});

	it("asks storage for a kept original only when the video may be a copy", async () => {
		mocks.video.source = {
			type: "desktopMP4",
			outputKey: "owner/video/.recording/outputs/recording/one.mp4",
		};
		await get("segments/video/segment_001.m4s");
		expect([mocks.editReads, mocks.heads]).toEqual([2, 0]);
		mocks.video.source = { type: "desktopMP4" };
		await get("segments/video/segment_001.m4s");
		expect([mocks.editReads, mocks.heads]).toEqual([4, 1]);
		await get("result.mp4");
		expect([mocks.editReads, mocks.heads]).toEqual([4, 1]);
	});

	it("still gives the film when only the kept original is there", async () => {
		mocks.video.source = { type: "webMP4" };
		mocks.original = true;
		for (const name of PUBLISHED_FILES)
			expect((await get(name)).status).toBe(200);
	});

	it.each([
		["the database", 500, { editsFail: true }],
		["the processing job", 500, { jobsFail: true }],
		["the storage", 500, { headFails: true }],
	])(
		"answers with an error when %s cannot say if there is an edit",
		async (_name, status, failure) => {
			Object.assign(mocks, failure);
			for (const type of ["webMP4", "desktopMP4"]) {
				mocks.video.source = { type };
				for (const name of RECORDING_FILES)
					expect((await get(name)).status).toBe(status);
			}
			expect(mocks.read).not.toHaveBeenCalled();
			for (const name of PUBLISHED_FILES)
				expect((await get(name)).status).toBe(200);
		},
	);
});
