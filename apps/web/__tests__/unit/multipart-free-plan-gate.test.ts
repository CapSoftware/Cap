import * as Db from "@cap/database/schema";
import { Video } from "@cap/web-domain";
import { Effect, Option } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const free = {
	stripeSubscriptionStatus: null,
	thirdPartyStripeSubscriptionId: null,
};
const pro = {
	stripeSubscriptionStatus: "active",
	thirdPartyStripeSubscriptionId: null,
};

const mocks = vi.hoisted(() => ({
	plans: new Map<unknown, unknown>(),
	getOwnedById: vi.fn(),
	abort: vi.fn(),
	complete: vi.fn(),
	startWorkflow: vi.fn(),
}));

const fakeDb = vi.hoisted(() => {
	const query = (table?: unknown) => ({
		from: (from: unknown) => query(from),
		innerJoin: () => query(table),
		set: () => query(table),
		where: () =>
			Object.assign(Promise.resolve(undefined), {
				limit: async () => {
					const row = mocks.plans.get(table);
					return row ? [row] : [];
				},
			}),
	});
	const db = {
		select: () => query(),
		update: () => query(),
		delete: () => query(),
		transaction: async (run: (tx: unknown) => Promise<unknown>) => run(db),
	};
	return db;
});

vi.mock("@cap/database", () => ({
	db: () => fakeDb,
	updateIfDefined: (value: unknown, column: unknown) => value ?? column,
}));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({ NEXTAUTH_SECRET: "test-secret" }),
	buildEnv: { NEXT_PUBLIC_IS_CAP: true },
}));
vi.mock("@cap/web-backend", async () => {
	const { Context, Layer } = await import("effect");
	return {
		Database: Context.GenericTag("test/Database"),
		VideosPolicy: Context.GenericTag("test/VideosPolicy"),
		Storage: { getAccessForVideo: vi.fn() },
		makeCurrentUserLayer: () => Layer.empty,
		provideOptionalAuth: (effect: unknown) => effect,
	};
});
vi.mock("@/app/api/utils", () => ({
	withAuth: async (
		c: { set: (key: string, value: unknown) => void },
		next: () => Promise<void>,
	) => {
		c.set("user", { id: "owner" });
		await next();
	},
}));
vi.mock("@/lib/server", async () => {
	const { Effect, Context, Layer } = await import("effect");
	return {
		runPromise: (effect: Effect.Effect<unknown, unknown, unknown>) =>
			Effect.runPromise(
				effect.pipe(
					Effect.provide(
						Layer.succeed(Context.GenericTag("test/VideosPolicy"), {
							getOwnedById: mocks.getOwnedById,
						}),
					),
					Effect.provide(
						Layer.succeed(Context.GenericTag("test/Database"), {
							use: (run: (db: unknown) => Promise<unknown>) =>
								Effect.promise(() => run(fakeDb)),
						}),
					),
				) as Effect.Effect<unknown>,
			),
	};
});
vi.mock("@/lib/free-plan-measure-probe", () => ({
	measureFreePlanObject: vi.fn(),
	runAfterResponse: vi.fn(),
}));
vi.mock("@/lib/google-drive-storage-quota", () => ({
	invalidateGoogleDriveStorageQuotaCache: vi.fn(async () => {}),
}));
vi.mock("@/lib/queue-video-transcription", () => ({
	queueVideoTranscription: vi.fn(),
	shouldQueueTranscriptionAfterMultipartComplete: vi.fn(() => false),
}));
vi.mock("@/lib/video-processing", () => ({
	startVideoProcessingWorkflow: mocks.startWorkflow,
}));

import { Storage } from "@cap/web-backend";
import { app } from "@/app/api/upload/[...route]/multipart";

const video = {
	id: Video.VideoId.make("video"),
	ownerId: "owner",
	orgId: "org",
	source: { type: "webMP4" },
	metadata: Option.none(),
	bucketId: Option.none(),
	storageIntegrationId: Option.none(),
	createdAt: new Date("2026-12-01T00:00:00Z"),
};

const PART_SIZE = 6 * 1024 * 1024;
const ETAG = '"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-1"';

const completeTwentyMinuteRecording = () =>
	app.request("/complete", {
		method: "POST",
		headers: { "Content-Type": "application/json" },
		body: JSON.stringify({
			videoId: "video",
			subpath: "raw-upload.webm",
			uploadId: "upload",
			parts: [{ partNumber: 1, etag: "etag-1", size: PART_SIZE }],
			durationInSecs: 20 * 60,
		}),
	});

describe("free plan duration gate on multipart completion", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		mocks.plans.clear();
		mocks.getOwnedById.mockReturnValue(Effect.succeed(Option.some([video])));
		mocks.abort.mockReturnValue(Effect.void);
		mocks.complete.mockReturnValue(Effect.succeed({ ETag: ETAG }));
		mocks.startWorkflow.mockResolvedValue("started");
		vi.mocked(Storage.getAccessForVideo).mockReturnValue(
			Effect.succeed([
				{
					provider: "s3",
					bucketName: "bucket",
					multipart: { abort: mocks.abort, complete: mocks.complete },
					headObject: () =>
						Effect.succeed({
							ContentLength: PART_SIZE,
							ETag: ETAG,
							ContentType: "video/webm",
						}),
				},
			]) as never,
		);
	});

	it("keeps a Pro owner's long recording made in a free owner's organization", async () => {
		mocks.plans.set(Db.users, pro);
		mocks.plans.set(Db.organizations, free);

		const response = await completeTwentyMinuteRecording();

		expect(response.status).toBe(200);
		expect(mocks.abort).not.toHaveBeenCalled();
		expect(mocks.startWorkflow).toHaveBeenCalledTimes(1);
	});

	it("still rejects a long recording when neither the owner nor the organization has Pro", async () => {
		mocks.plans.set(Db.users, free);
		mocks.plans.set(Db.organizations, free);

		const response = await completeTwentyMinuteRecording();

		expect(response.status).toBe(403);
		expect(mocks.abort).toHaveBeenCalledWith(
			"owner/video/raw-upload.webm",
			"upload",
		);
		expect(mocks.complete).not.toHaveBeenCalled();
	});
});
