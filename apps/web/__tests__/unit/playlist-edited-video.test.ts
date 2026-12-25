import type { HttpApi } from "@effect/platform";
import type { Context, Layer as EffectLayer } from "effect";
import { afterAll, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	rawFileKey: null as string | null,
	viewer: null as string | null,
	edits: [] as { videoId: string }[],
	jobs: [] as { errorCode?: string | null; updatedAt?: Date }[],
	writtenAt: undefined as Date | undefined,
	jobsFail: false,
	editsFail: false,
	original: false,
	rawUpload: false,
	headFails: false,
	complete: true,
	customBucket: false,
	source: {} as { type: string; outputKey?: string },
	sign: vi.fn(),
	dispose: async () => {},
}));

vi.mock("@cap/env", () => ({
	serverEnv: () => ({ WEB_URL: "https://cap.so" }),
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://cap.so" },
	NODE_ENV: "test",
}));

vi.mock("@cap/database", async () => {
	const { videoProcessingJobs } = await import("@cap/database/schema");
	return {
		db: () => ({
			select: () => ({
				from: (table: unknown) => ({
					where: () => ({
						limit: async () => {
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
vi.mock("@/lib/free-plan-measure", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/free-plan-measure")>()),
	isVideoOverFreePlanDuration: async () => false,
}));
vi.mock("@/lib/free-plan-measure-probe", () => ({
	firstViewDecision: async () => "play",
	measureFreePlanObjectIfNeeded: () => {},
	remeasureHeldVideoIfNeeded: () => {},
	runAfterResponse: () => {},
}));

vi.mock("@cap/web-backend", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@cap/web-backend")>();
	const { Context, Effect, Option } = await import("effect");
	const { CurrentUser, Storage: StorageDomain } = await import(
		"@cap/web-domain"
	);
	const bucket = {
		provider: "s3",
		headObject: (key: string) =>
			mocks.headFails
				? Effect.fail(
						new StorageDomain.StorageError({
							cause: { $metadata: { httpStatusCode: 503 } },
						}),
					)
				: (mocks.original && key === "owner/recording/source/original.mp4") ||
						(mocks.rawUpload && key === "owner/recording/raw-upload.mp4") ||
						key.endsWith("/transcription.vtt")
					? Effect.succeed({
							ContentLength: 10,
							LastModified: mocks.writtenAt,
						})
					: Effect.fail(
							new StorageDomain.StorageError({
								cause: { $metadata: { httpStatusCode: 404 } },
							}),
						),
		listObjects: () => Effect.succeed({ Contents: [] }),
		getObject: () =>
			Effect.sync(() =>
				Option.some(
					JSON.stringify({
						version: 2,
						video_init_uploaded: true,
						audio_init_uploaded: true,
						video_segments: [{ index: 1, duration: 3 }],
						audio_segments: [{ index: 1, duration: 3 }],
						is_complete: mocks.complete,
					}),
				),
			),
		getSignedObjectUrl: (key: string) =>
			Effect.sync(() => {
				mocks.sign(key);
				return `https://media.example.com/${key}?Signature=s`;
			}),
	};
	return {
		...actual,
		provideOptionalAuth: <A, E, R>(
			effect: import("effect").Effect.Effect<A, E, R>,
		) =>
			mocks.viewer
				? Effect.provideService(effect, CurrentUser, {
						id: mocks.viewer,
					} as never)
				: effect,
		Database: Object.assign(Context.GenericTag("RawPreviewTestDatabase"), {
			testService: {
				use: () =>
					Effect.succeed(
						mocks.rawFileKey ? [{ rawFileKey: mocks.rawFileKey }] : [],
					),
			},
		}),
		Storage: Object.assign(Context.GenericTag("RawPreviewTestStorage"), {
			getAccessForVideo: () =>
				Effect.succeed([
					bucket,
					mocks.customBucket ? Option.some({}) : Option.none(),
				] as const),
		}),
		Videos: Object.assign(Context.GenericTag("RawPreviewTestVideos"), {
			testService: {
				getByIdForViewing: () =>
					Effect.succeed(
						Option.some([
							{
								id: "recording",
								ownerId: "owner",
								source: mocks.source,
							},
						]),
					),
			},
		}),
	};
});

vi.mock("@/lib/server", async () => {
	const { Database, Storage, Videos } = await import("@cap/web-backend");
	const { HttpApiBuilder, HttpServer } = await import("@effect/platform");
	const { Layer } = await import("effect");
	return {
		apiToHandler: (
			api: EffectLayer.Layer<
				HttpApi.Api,
				never,
				| Context.Tag.Identifier<typeof Storage>
				| Context.Tag.Identifier<typeof Videos>
				| Context.Tag.Identifier<typeof Database>
			>,
		) => {
			const videos = Videos as unknown as {
				testService: Context.Tag.Service<typeof Videos>;
			};
			const database = Database as unknown as {
				testService: Context.Tag.Service<typeof Database>;
			};
			const handler = api.pipe(
				Layer.provideMerge(
					Layer.succeed(Storage, {} as Context.Tag.Service<typeof Storage>),
				),
				Layer.provideMerge(Layer.succeed(Videos, videos.testService)),
				Layer.provideMerge(Layer.succeed(Database, database.testService)),
				Layer.merge(HttpServer.layerContext),
				HttpApiBuilder.toWebHandler,
			);
			mocks.dispose = handler.dispose;
			return handler.handler;
		},
	};
});

vi.mock("@/lib/shareable-link-quota", () => ({
	isVideoLockedByShareableLinkLimit: async () => false,
}));

import { GET } from "@/app/api/playlist/route";

const get = (query: string) =>
	GET(new Request(`https://cap.so/api/playlist?videoId=recording&${query}`));

const edited = {
	type: "desktopMP4",
	outputKey: "owner/recording/.recording/outputs/edit-token/result.mp4",
};

const UPLOADED = new Date("2026-12-01T10:00:00Z");
const BEFORE = new Date("2026-12-01T09:59:00Z");
const AFTER = new Date("2026-12-01T10:01:00Z");

const RECORDING_SOURCES = [
	"videoType=segments-master",
	"videoType=segments-video",
	"videoType=segments-audio",
	"videoType=segments-status",
	"videoType=segments-master&earlyPlayback=1",
	"videoType=segments-video&requireComplete=1",
	"videoType=raw-preview",
];

describe("playlists of an edited video", () => {
	beforeEach(() => {
		mocks.viewer = null;
		mocks.edits = [];
		mocks.jobs = [];
		mocks.writtenAt = AFTER;
		mocks.jobsFail = false;
		mocks.editsFail = false;
		mocks.original = false;
		mocks.rawUpload = true;
		mocks.headFails = false;
		mocks.complete = true;
		mocks.customBucket = false;
		mocks.rawFileKey = null;
		mocks.source = edited;
		mocks.sign.mockClear();
	});
	afterAll(() => mocks.dispose());

	describe.each([
		["an edit with its own published file", edited, {}],
		[
			"an older edit that replaced result.mp4",
			{ type: "webMP4" },
			{ edits: [{ videoId: "recording" }] },
		],
		["a duplicate of an edited video", { type: "webMP4" }, { original: true }],
		[
			"a recording that was uploaded again",
			{
				type: "desktopMP4",
				outputKey: "owner/recording/.recording/outputs/reupload-1/result.mp4",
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
			mocks.source = source;
			Object.assign(mocks, state);
		});

		it.each(RECORDING_SOURCES)("does not give a viewer %s", async (query) => {
			expect((await get(query)).status).toBe(404);
			mocks.viewer = "somebody-else";
			expect((await get(query)).status).toBe(404);
			expect(mocks.sign).not.toHaveBeenCalled();
		});

		it("keeps enhanced audio for the owner", async () => {
			mocks.customBucket = true;
			const query = "videoType=mp4&fileType=enhanced-audio";
			expect((await get(query)).status).toBe(404);
			expect(mocks.sign).not.toHaveBeenCalled();
		});

		it.each(["mp4", "video", "audio", "master"])(
			"plays the published film for %s",
			async (type) => {
				const response = await get(`videoType=${type}`);
				expect(response.status).toBe(302);
				expect(mocks.sign).toHaveBeenCalledWith(
					mocks.source.outputKey ?? "owner/recording/result.mp4",
				);
			},
		);

		it("still gives a viewer the captions", async () => {
			mocks.customBucket = true;
			const response = await get("videoType=mp4&fileType=transcription");
			expect(response.status).toBe(200);
		});

		it("keeps the recording open to the owner", async () => {
			mocks.viewer = "owner";
			expect((await get("videoType=segments-master")).status).toBe(200);
			expect((await get("videoType=segments-video")).status).toBe(200);
		});
	});

	it("gives viewers the captions of a new upload once they are new", async () => {
		const query = "videoType=mp4&fileType=transcription";
		mocks.customBucket = true;
		mocks.source = {
			type: "desktopMP4",
			outputKey: "owner/recording/.recording/outputs/reupload-1/result.mp4",
		};
		mocks.jobs = [{ errorCode: "output-replaced", updatedAt: UPLOADED }];
		mocks.writtenAt = BEFORE;
		expect((await get(query)).status).toBe(404);
		mocks.viewer = "somebody-else";
		expect((await get(query)).status).toBe(404);
		mocks.viewer = "owner";
		expect((await get(query)).status).toBe(200);
		mocks.viewer = null;
		mocks.writtenAt = AFTER;
		expect((await get(query)).status).toBe(200);
	});

	it("plays a recording to viewers while it uploads", async () => {
		mocks.source = { type: "desktopSegments" };
		mocks.complete = false;
		expect((await get("videoType=segments-master")).status).toBe(200);
		expect((await get("videoType=segments-video")).status).toBe(200);
	});

	it.each([undefined, "owner/recording/.recording/outputs/generation/one.mp4"])(
		"keeps playing to viewers after the upload has become the MP4 %s",
		async (outputKey) => {
			mocks.source = { type: "desktopMP4", outputKey };
			for (const jobs of [
				[],
				[{ errorCode: null }],
				[{ errorCode: "other" }],
			]) {
				mocks.jobs = jobs;
				expect((await get("videoType=segments-master")).status).toBe(200);
				expect((await get("videoType=segments-video")).status).toBe(200);
			}
		},
	);

	it("shows viewers a raw upload that is being processed", async () => {
		mocks.source = { type: "webMP4" };
		mocks.rawFileKey = "owner/recording/raw-upload.mp4";
		expect((await get("videoType=raw-preview")).status).toBe(302);
	});

	it("still finds the raw upload of a video that was never edited", async () => {
		mocks.source = { type: "webMP4" };
		expect((await get("videoType=raw-preview")).status).toBe(302);
	});

	it.each([
		["the database", { editsFail: true }],
		["the processing job", { jobsFail: true }],
		["the storage", { headFails: true }],
	])(
		"answers with an error when %s cannot say if there is an edit",
		async (_name, failure) => {
			mocks.source = { type: "desktopMP4" };
			Object.assign(mocks, failure);
			for (const query of RECORDING_SOURCES)
				expect((await get(query)).status).toBe(500);
			expect(mocks.sign).not.toHaveBeenCalled();
			expect((await get("videoType=mp4")).status).toBe(302);
		},
	);
});
