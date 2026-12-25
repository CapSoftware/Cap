import { Storage, User, Video } from "@cap/web-domain";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

type StoredObject = {
	id: string;
	integrationId: Storage.StorageIntegrationId;
	ownerId: User.UserId;
	videoId: Video.VideoId | null;
	objectKey: string;
	providerObjectId: string;
	uploadSessionUrl: string | null;
	uploadStatus: "pending" | "complete" | "error";
	contentType: string | null;
	contentLength: number | null;
	metadata: Storage.StorageObjectMetadata | null;
};

const integrationId = Storage.StorageIntegrationId.make("integration-1");
const ownerId = User.UserId.make("user-1");
const videoId = Video.VideoId.make("video-1");
const warningKey = ".cap-warnings/video-1/DO_NOT_EDIT_OR_DELETE.txt";

const drive = vi.hoisted(() => ({
	objects: new Map<string, unknown>(),
	failure: null as null | (() => Error),
}));

vi.mock("@cap/database", () => ({
	db: () => ({
		select: () => ({
			from: () => ({
				where: async () => [{ id: "video-1", ownerId: "user-1" }],
			}),
		}),
		update: () => ({ set: () => ({ where: async () => undefined }) }),
	}),
	updateIfDefined: (value: unknown, column: unknown) => value ?? column,
}));

vi.mock("@/app/api/utils", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/app/api/utils")>()),
	withAuth: async (
		c: { set: (key: string, value: unknown) => void },
		next: () => Promise<void>,
	) => {
		c.set("user", { id: "user-1" });
		await next();
	},
}));

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://cap.test" },
	serverEnv: () => ({
		GOOGLE_CLIENT_ID: "client-id",
		GOOGLE_CLIENT_SECRET: "client-secret",
		WEB_URL: "https://cap.test",
	}),
}));

vi.mock("@/lib/server", async () => {
	const { Cause, Effect, Exit } = await import("effect");
	return {
		runPromise: <A, E>(effect: import("effect").Effect.Effect<A, E>) =>
			Effect.runPromiseExit(effect).then((exit) => {
				if (Exit.isFailure(exit)) {
					if (Cause.isDieType(exit.cause)) throw exit.cause.defect;
					throw exit;
				}
				return exit.value;
			}),
	};
});

vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: (video: unknown) => video,
}));

vi.mock("@cap/web-backend", async () => {
	const { Effect, Option } = await import("effect");
	const { Storage } = await import("@cap/web-domain");
	const { createGoogleDriveResumableUpload } = await import(
		"../../../../packages/web-backend/src/Storage/GoogleDrive"
	);
	const objects = drive.objects as Map<string, StoredObject>;
	const snapshot = (object: StoredObject | undefined) =>
		Option.fromNullable(object ? { ...object } : undefined);
	const repo = {
		getObjectByKey: (_: unknown, key: string) =>
			Effect.sync(() => snapshot(objects.get(key))),
		reserveObject: (input: StoredObject) =>
			Effect.sync(() => {
				const existing = objects.get(input.objectKey);
				if (existing) return { ...existing };
				const created = {
					...input,
					id: `object-${objects.size + 1}`,
					uploadSessionUrl: null,
					uploadStatus: input.uploadStatus ?? "pending",
					contentType: input.contentType ?? null,
					contentLength: input.contentLength ?? null,
					metadata: input.metadata ?? null,
				};
				objects.set(input.objectKey, created);
				return { ...created };
			}),
		deleteObjectByKey: (_: unknown, key: string, providerObjectId?: string) =>
			Effect.sync(() => {
				if (
					providerObjectId === undefined ||
					objects.get(key)?.providerObjectId === providerObjectId
				)
					objects.delete(key);
			}),
		markObjectComplete: (_: unknown, key: string) =>
			Effect.sync(() => {
				const object = objects.get(key);
				if (object) object.uploadStatus = "complete";
			}),
		updateObjectIfCurrent: () => Effect.succeed(true),
		updateObjectFileName: () => Effect.succeed(true),
		getVideoForNameSync: () => Effect.succeed(Option.none()),
	};
	const token = {
		accessToken: "access-token",
		expiresAt: new Date("2100-01-01T00:00:00.000Z"),
	};
	const tokenStore = {
		cacheKey: "drive-full-test",
		getInitialAccessTokenCache: () => Effect.succeed(Option.some(token)),
		getAccessTokenCache: () => Effect.succeed(Option.some(token)),
		claimRefreshLease: () => Effect.succeed(true),
		saveAccessTokenCache: () => Effect.succeed(true),
		releaseRefreshLease: () => Effect.void,
	};
	const bucket = {
		createUploadTarget: (key: string, input: { contentType: string }) => {
			const upload: import("effect").Effect.Effect<string, unknown> =
				drive.failure
					? Effect.fail(drive.failure())
					: createGoogleDriveResumableUpload(
							repo as never,
							{
								refreshToken: "refresh-token",
								folderId: "root-folder",
							} as never,
							{
								integrationId: "integration-1" as never,
								ownerId: "user-1" as never,
								videoId: "video-1" as never,
								key,
								contentType: input.contentType,
							},
							tokenStore,
						);
			return upload.pipe(
				Effect.mapError((cause) => new Storage.StorageError({ cause })),
				Effect.map((url) => ({ type: "put", url, headers: {} })),
			);
		},
	};
	return {
		Storage: { getAccessForVideo: () => Effect.succeed([bucket]) },
	};
});

import { GoogleDriveRequestError } from "@cap/web-backend/src/Storage/GoogleDrive";
import { app } from "@/app/api/upload/[...route]/signed";

const objects = drive.objects as Map<string, StoredObject>;

const driveError = (status: number, reason: string, message: string) =>
	new Response(
		JSON.stringify({
			error: {
				code: status,
				message,
				errors: [{ reason, domain: "global", message }],
			},
		}),
		{ status, headers: { "Content-Type": "application/json" } },
	);

const quotaExceeded = () =>
	driveError(
		403,
		"storageQuotaExceeded",
		"The user's Drive storage quota has been exceeded.",
	);

let generatedIds = 0;

const fullDrive = () =>
	vi.fn(async (input: string | URL | Request) =>
		String(input).includes("/files/generateIds")
			? Response.json({ ids: [`generated-${++generatedIds}`] })
			: quotaExceeded(),
	);

const seedFolders = () => {
	for (const key of [".cap-folders/video-1", ".cap-folders/video-1/segments"])
		objects.set(key, {
			id: key,
			integrationId,
			ownerId,
			videoId,
			objectKey: key,
			providerObjectId: `${key}-id`,
			uploadSessionUrl: null,
			uploadStatus: "complete",
			contentType: "application/vnd.google-apps.folder",
			contentLength: null,
			metadata: null,
		});
};

const signed = (subpath: string) =>
	app.request("https://cap.test/", {
		method: "POST",
		headers: { "Content-Type": "application/json" },
		body: JSON.stringify({ videoId: "video-1", subpath, method: "put" }),
	});

const batch = (subpaths: string[]) =>
	app.request("https://cap.test/batch", {
		method: "POST",
		headers: { "Content-Type": "application/json" },
		body: JSON.stringify({ videoId: "video-1", subpaths }),
	});

const storageFullBody = {
	error:
		"Your Google Drive is full. Free up space in Google Drive, then try the upload again.",
	code: "google_drive_storage_full",
};

describe("signed uploads to a full Google Drive", () => {
	beforeEach(() => {
		objects.clear();
		drive.failure = null;
		seedFolders();
		vi.spyOn(console, "log").mockImplementation(() => undefined);
		vi.spyOn(console, "warn").mockImplementation(() => undefined);
		vi.spyOn(console, "error").mockImplementation(() => undefined);
	});

	afterEach(() => {
		vi.unstubAllGlobals();
		vi.restoreAllMocks();
	});

	it("answers a single signed upload with a stable storage-full error", async () => {
		vi.stubGlobal("fetch", fullDrive());

		const response = await signed("segments/video/init.mp4");

		expect(response.status).toBe(403);
		expect(await response.json()).toEqual(storageFullBody);
		expect(objects.has(warningKey)).toBe(false);
	});

	it("answers a batch with the same error", async () => {
		vi.stubGlobal("fetch", fullDrive());

		const response = await batch([
			"segments/video/init.mp4",
			"segments/audio/init.mp4",
			"segments/manifest.json",
			"segments/video/segment_001.m4s",
			"segments/audio/segment_001.m4s",
		]);

		expect(response.status).toBe(403);
		expect(await response.json()).toEqual(storageFullBody);
	});

	it("answers concurrent requests while another request writes the notice file", async () => {
		const others = [
			"segments/audio/init.mp4",
			"segments/video/segment_001.m4s",
			"segments/audio/segment_001.m4s",
		];
		const writing = Promise.withResolvers<void>();
		const othersAnswered = Promise.withResolvers<void>();
		let refused = 0;
		vi.stubGlobal(
			"fetch",
			vi.fn(async (input: string | URL | Request) => {
				const url = String(input);
				if (url.includes("/files/generateIds"))
					return Response.json({ ids: [`generated-${++generatedIds}`] });
				if (url.includes("uploadType=multipart")) {
					writing.resolve();
					await othersAnswered.promise;
				} else if (++refused === others.length) {
					othersAnswered.resolve();
				}
				return quotaExceeded();
			}),
		);

		const creator = signed("segments/video/init.mp4");
		await writing.promise;
		const answered = await Promise.all(others.map(signed));
		const created = await creator;

		expect([created, ...answered].map((response) => response.status)).toEqual([
			403, 403, 403, 403,
		]);
		expect(objects.has(warningKey)).toBe(false);
	});

	it.each([
		[
			"a rate limit",
			() =>
				new GoogleDriveRequestError(
					403,
					JSON.stringify({
						error: { errors: [{ reason: "userRateLimitExceeded" }] },
					}),
				),
		],
		[
			"a permission error",
			() =>
				new GoogleDriveRequestError(
					403,
					JSON.stringify({
						error: { errors: [{ reason: "insufficientPermissions" }] },
					}),
				),
		],
		["an unknown failure", () => new Error("Drive unavailable")],
	])("keeps %s a retryable server error", async (_name, failure) => {
		drive.failure = failure;

		const single = await signed("segments/video/init.mp4");
		const many = await batch(["segments/video/init.mp4"]);

		expect(single.status).toBe(500);
		expect(many.status).toBe(500);
	});

	it("keeps signing uploads when Drive has room", async () => {
		vi.stubGlobal(
			"fetch",
			vi.fn(async (input: string | URL | Request) => {
				const url = String(input);
				if (url.includes("/files/generateIds"))
					return Response.json({ ids: [`generated-${++generatedIds}`] });
				if (url.includes("uploadType=resumable"))
					return new Response("", {
						status: 200,
						headers: { Location: "https://upload.test/session" },
					});
				return Response.json({ id: "created" });
			}),
		);

		const response = await signed("segments/video/init.mp4");

		expect(response.status).toBe(200);
		expect(objects.get(warningKey)?.uploadStatus).toBe("complete");
	});
});
