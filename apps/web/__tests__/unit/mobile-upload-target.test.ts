import {
	CurrentUser,
	DatabaseError,
	HttpAuthMiddleware,
	Organisation,
	User,
	Video,
} from "@cap/web-domain";
import {
	type HttpApi,
	HttpApiBuilder,
	HttpApiError,
	HttpServer,
} from "@effect/platform";
import type { MySqlTable } from "drizzle-orm/mysql-core";
import { Effect, Layer, Option } from "effect";
import { afterAll, beforeEach, describe, expect, it, vi } from "vitest";
import {
	Database,
	type DbClient,
} from "../../../../packages/web-backend/src/Database";

const mocks = vi.hoisted(() => ({
	createUploadTarget: vi.fn(),
	getAccessForVideo: vi.fn(),
	getById: vi.fn(),
	headObject: vi.fn(),
	rows: [] as { isScreenshot: boolean; uploadVideoId: string | null }[],
	signedIn: true,
}));

vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "false" },
	NODE_ENV: "test",
	serverEnv: () => ({ WEB_URL: "https://cap.test" }),
}));
vi.mock("@cap/database", () => ({ db: () => database }));
vi.mock("@cap/database/auth/auth-options", () => ({ authOptions: () => ({}) }));
vi.mock("@cap/database/emails/config", () => ({ sendEmail: vi.fn() }));
vi.mock("@cap/database/video-sharing-default", () => ({
	getNewVideoPublic: vi.fn(async () => true),
}));
vi.mock("@/app/(org)/dashboard/analytics/data", () => ({}));
vi.mock("@/lib/account-deletion-request", () => ({}));
vi.mock("@/lib/desktop-segments-finalization", () => ({}));
vi.mock("@/lib/loom-concierge", () => ({}));
vi.mock("@/lib/loom-download-url", () => ({}));
vi.mock("@/lib/Notification", () => ({}));
vi.mock("@/lib/organization-provisioning", () => ({}));
vi.mock("@/lib/rate-limit", () => ({
	isRateLimited: vi.fn(async () => false),
	RATE_LIMIT_IDS: {},
}));
vi.mock("@/lib/sync-video-storage-names", () => ({}));
vi.mock("@/lib/video-processing", () => ({}));
vi.mock("@/workflows/import-loom-video", () => ({}));
vi.mock("workflow/api", () => ({ getRun: vi.fn(), start: vi.fn() }));
vi.mock("workflow/runtime", () => ({ getWorld: () => ({}) }));
vi.mock("@cap/web-backend", async () => {
	const { Context } = await import("effect");
	const { Database } = await import(
		"../../../../packages/web-backend/src/Database"
	);
	return {
		Database,
		Storage: Context.GenericTag("mobile-upload-target-test/Storage"),
		Tinybird: Context.GenericTag("mobile-upload-target-test/Tinybird"),
		VideosPolicy: Context.GenericTag("mobile-upload-target-test/VideosPolicy"),
		VideosRepo: Context.GenericTag("mobile-upload-target-test/VideosRepo"),
		Videos: Context.GenericTag("mobile-upload-target-test/Videos"),
		ImageUploads: Context.GenericTag("mobile-upload-target-test/ImageUploads"),
	};
});

const user = {
	id: User.UserId.make("uploader"),
	email: "uploader@example.com",
	activeOrganizationId: Organisation.OrganisationId.make("organization"),
	iconUrlOrKey: Option.none(),
};

const database = {
	select: () => ({
		from: (_table: MySqlTable) => {
			const query = {
				leftJoin: () => query,
				innerJoin: () => query,
				where: () => Object.assign(Promise.resolve(mocks.rows), query),
				limit: async () => mocks.rows,
			};
			return query;
		},
	}),
};

let dispose: () => Promise<void>;
vi.mock("@/lib/server", async () => {
	const { Videos, VideosRepo, ImageUploads, Storage } = await import(
		"@cap/web-backend"
	);
	return {
		runPromise: Effect.runPromise,
		apiToHandler: (
			api: Layer.Layer<HttpApi.Api, never, Database | HttpAuthMiddleware>,
		) => {
			const web = HttpApiBuilder.toWebHandler(
				api.pipe(
					Layer.provide(
						Layer.succeed(
							Database,
							Database.make({
								use: (callback) =>
									Effect.tryPromise({
										try: () => callback(database as unknown as DbClient),
										catch: (cause) => new DatabaseError({ cause }),
									}),
							}),
						),
					),
					Layer.provide(Layer.mock(Videos, { _tag: "Videos" })),
					Layer.provide(
						Layer.succeed(Storage, {
							getAccessForVideo: mocks.getAccessForVideo,
						} as never),
					),
					Layer.provide(
						Layer.succeed(VideosRepo, { getById: mocks.getById } as never),
					),
					Layer.provide(Layer.mock(ImageUploads, { _tag: "ImageUploads" })),
					Layer.provide(
						Layer.succeed(
							HttpAuthMiddleware,
							Effect.suspend(() =>
								mocks.signedIn
									? Effect.succeed(CurrentUser.of(user))
									: Effect.fail(new HttpApiError.Unauthorized()),
							),
						),
					),
					Layer.merge(HttpServer.layerContext),
				),
			);
			dispose = web.dispose;
			return web.handler;
		},
	};
});

const { POST } = await import("@/app/api/mobile/[...route]/route");

const videoId = Video.VideoId.make("video");
const rawFileKey = "uploader/video/raw-upload.mov";

function retarget(
	body: { rawFileKey: string; contentType: string },
	id: string = videoId,
) {
	return POST(
		new Request(`http://localhost/api/mobile/uploads/${id}/target`, {
			method: "POST",
			headers: { "Content-Type": "application/json" },
			body: JSON.stringify(body),
		}),
	);
}

function storedVideo(ownerId: string, sourceType: string) {
	return Option.some([
		{ id: videoId, ownerId, source: { type: sourceType } },
		Option.none(),
	]);
}

beforeEach(() => {
	mocks.signedIn = true;
	mocks.rows = [{ isScreenshot: false, uploadVideoId: videoId }];
	mocks.getById
		.mockReset()
		.mockReturnValue(Effect.succeed(storedVideo(user.id, "webMP4")));
	mocks.createUploadTarget
		.mockReset()
		.mockImplementation((_key: string, input: { contentType: string }) =>
			Effect.succeed({
				type: "put",
				url: "https://storage.test/fresh",
				headers: { "Content-Type": input.contentType },
			}),
		);
	mocks.headObject.mockReset().mockReturnValue(
		Effect.fail({
			_tag: "S3Error",
			cause: { name: "NotFound", $metadata: { httpStatusCode: 404 } },
		}),
	);
	mocks.getAccessForVideo.mockReset().mockReturnValue(
		Effect.succeed([
			{
				createUploadTarget: mocks.createUploadTarget,
				headObject: mocks.headObject,
			},
			Option.none(),
		]),
	);
});

afterAll(async () => {
	await dispose();
});

describe("POST /api/mobile/uploads/:id/target", () => {
	it("gives the owner a fresh target for the same key and type", async () => {
		const response = await retarget({
			rawFileKey,
			contentType: "video/quicktime",
		});

		expect(response.status).toBe(200);
		const body = await response.json();
		expect(body.upload).toEqual({
			type: "put",
			url: "https://storage.test/fresh",
			headers: { "Content-Type": "video/quicktime" },
		});
		expect(mocks.createUploadTarget).toHaveBeenCalledWith(rawFileKey, {
			contentType: "video/quicktime",
			method: "put",
			fields: {
				"Content-Type": "video/quicktime",
				"x-amz-meta-userid": user.id,
				"x-amz-meta-source": "cap-mobile-ios",
			},
		});
	});

	it("gives the owner a fresh target for a photo upload", async () => {
		mocks.rows = [{ isScreenshot: true, uploadVideoId: null }];
		const key = "uploader/video/screenshot/screen-capture.jpg";

		const response = await retarget({
			rawFileKey: key,
			contentType: "image/jpeg",
		});

		expect(response.status).toBe(200);
		expect(mocks.createUploadTarget).toHaveBeenCalledWith(
			key,
			expect.objectContaining({ contentType: "image/jpeg" }),
		);
	});

	it("refuses a new target once the photo has landed", async () => {
		mocks.rows = [{ isScreenshot: true, uploadVideoId: null }];
		mocks.headObject.mockReturnValue(Effect.succeed({ ContentLength: 10 }));

		const response = await retarget({
			rawFileKey: "uploader/video/screenshot/screen-capture.jpg",
			contentType: "image/jpeg",
		});

		expect(response.status).toBe(400);
		expect(mocks.createUploadTarget).not.toHaveBeenCalled();
	});

	it("refuses a photo target when storage cannot say whether it landed", async () => {
		mocks.rows = [{ isScreenshot: true, uploadVideoId: null }];
		mocks.headObject.mockReturnValue(
			Effect.fail({
				_tag: "S3Error",
				cause: { name: "SlowDown", $metadata: { httpStatusCode: 503 } },
			}),
		);

		const response = await retarget({
			rawFileKey: "uploader/video/screenshot/screen-capture.jpg",
			contentType: "image/jpeg",
		});

		expect(response.status).toBe(500);
		expect(mocks.createUploadTarget).not.toHaveBeenCalled();
	});

	it("refuses a request that is not signed in", async () => {
		mocks.signedIn = false;

		const response = await retarget({
			rawFileKey,
			contentType: "video/quicktime",
		});

		expect(response.status).toBe(401);
		expect(mocks.createUploadTarget).not.toHaveBeenCalled();
	});

	it("refuses another user's video", async () => {
		mocks.getById.mockReturnValue(
			Effect.succeed(storedVideo("someone-else", "webMP4")),
		);

		const response = await retarget({
			rawFileKey: "someone-else/video/raw-upload.mov",
			contentType: "video/quicktime",
		});

		expect(response.status).toBe(404);
		expect(mocks.createUploadTarget).not.toHaveBeenCalled();
	});

	it("refuses a video that does not exist", async () => {
		mocks.rows = [];
		mocks.getById.mockReturnValue(Effect.succeedNone);

		const response = await retarget(
			{
				rawFileKey: "uploader/missing/raw-upload.mov",
				contentType: "video/quicktime",
			},
			"missing",
		);

		expect(response.status).toBe(404);
		expect(mocks.createUploadTarget).not.toHaveBeenCalled();
	});

	it.each([
		["a recording", "desktopSegments"],
		["a Loom import", "loom"],
	])("refuses %s, which is not a file upload", async (_name, sourceType) => {
		mocks.getById.mockReturnValue(
			Effect.succeed(storedVideo(user.id, sourceType)),
		);

		const response = await retarget({
			rawFileKey,
			contentType: "video/quicktime",
		});

		expect(response.status).toBe(400);
		expect(mocks.createUploadTarget).not.toHaveBeenCalled();
	});

	it("refuses an upload that has already finished", async () => {
		mocks.rows = [{ isScreenshot: false, uploadVideoId: null }];

		const response = await retarget({
			rawFileKey,
			contentType: "video/quicktime",
		});

		expect(response.status).toBe(400);
		expect(mocks.createUploadTarget).not.toHaveBeenCalled();
	});

	it.each([
		["another user's folder", "someone-else/video/raw-upload.mov"],
		["another video's folder", "uploader/other/raw-upload.mov"],
		["a parent folder", "uploader/video/../other/raw-upload.mov"],
		["a nested path", "uploader/video/raw-upload.mov/extra"],
		["another object name", "uploader/video/result.mp4"],
		[
			"a screenshot key on a video",
			"uploader/video/screenshot/screen-capture.jpg",
		],
		["a key with a query", "uploader/video/raw-upload.mov?x=1"],
	])("refuses a key in %s", async (_name, key) => {
		const response = await retarget({
			rawFileKey: key,
			contentType: "video/quicktime",
		});

		expect(response.status).toBe(400);
		expect(mocks.createUploadTarget).not.toHaveBeenCalled();
	});

	it.each([
		["a video key on a photo", "uploader/video/raw-upload.mov", "image/jpeg"],
		[
			"a type that does not match the photo",
			"uploader/video/screenshot/screen-capture.jpg",
			"image/png",
		],
	])("refuses %s", async (_name, key, contentType) => {
		mocks.rows = [{ isScreenshot: true, uploadVideoId: null }];

		const response = await retarget({ rawFileKey: key, contentType });

		expect(response.status).toBe(400);
		expect(mocks.createUploadTarget).not.toHaveBeenCalled();
	});

	it("refuses a type that is not a video", async () => {
		const response = await retarget({ rawFileKey, contentType: "text/html" });

		expect(response.status).toBe(400);
		expect(mocks.createUploadTarget).not.toHaveBeenCalled();
	});
});
