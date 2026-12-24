import { Video } from "@cap/web-domain";
import { Effect, Option } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	getOwnedById: vi.fn(),
	storage: vi.fn(),
	limit: vi.fn(),
	prefetch: vi.fn(),
	pending: [] as Promise<unknown>[],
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
		Storage: { getAccessForVideo: mocks.storage },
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
							use: () => Effect.void,
						}),
					),
				) as Effect.Effect<unknown>,
			),
	};
});
vi.mock("@/lib/free-plan-duration", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/free-plan-duration")>()),
	getFreePlanDurationLimit: mocks.limit,
}));
vi.mock("@/lib/free-plan-measure-probe", () => ({
	measureFreePlanObject: vi.fn(),
	runAfterResponse: (task: () => Promise<unknown>) => {
		mocks.pending.push(task());
	},
}));
vi.mock("@/lib/progressive-processing", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/progressive-processing")>()),
	progressiveArm: () => "prefetch",
	requestProgressivePrefetch: mocks.prefetch,
}));
vi.mock("@/lib/google-drive-storage-quota", () => ({
	invalidateGoogleDriveStorageQuotaCache: vi.fn(async () => {}),
}));
vi.mock("@/lib/queue-video-transcription", () => ({
	queueVideoTranscription: vi.fn(),
	shouldQueueTranscriptionAfterMultipartComplete: vi.fn(),
}));
vi.mock("@/lib/video-processing", () => ({
	startVideoProcessingWorkflow: vi.fn(async () => "started"),
}));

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

const initiate = () =>
	app.request("/initiate", {
		method: "POST",
		headers: { "Content-Type": "application/json" },
		body: JSON.stringify({
			videoId: "video",
			subpath: "raw-upload.webm",
			contentType: "video/webm",
		}),
	});

describe("browser recording prefetch", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		mocks.pending.length = 0;
		mocks.getOwnedById.mockReturnValue(Effect.succeed(Option.some([video])));
		mocks.prefetch.mockResolvedValue(true);
		mocks.storage.mockReturnValue(
			Effect.succeed([
				{
					provider: "s3",
					bucketName: "bucket",
					multipart: {
						create: () => Effect.succeed({ UploadId: "upload" }),
						getPresignedReadPartUrl: () => Effect.succeed("https://read"),
					},
					getInternalPresignedPutUrl: () => Effect.succeed("https://put"),
					getInternalSignedObjectUrl: () => Effect.succeed("https://cancel"),
				},
			]),
		);
	});

	it("asks for the same length cap as processing on the free plan", async () => {
		mocks.limit.mockResolvedValue(330);

		const response = await initiate();
		await Promise.all(mocks.pending);

		expect(response.status).toBe(200);
		expect(mocks.limit).toHaveBeenCalledWith(
			expect.objectContaining({ id: "video", ownerId: "owner", orgId: "org" }),
		);
		expect(mocks.prefetch).toHaveBeenCalledWith(
			expect.objectContaining({ videoId: "video", maxOutputSeconds: 330 }),
		);
	});

	it("sends no cap when the plan has no length limit", async () => {
		mocks.limit.mockResolvedValue(null);

		const response = await initiate();
		await Promise.all(mocks.pending);

		expect(response.status).toBe(200);
		expect(mocks.prefetch).toHaveBeenCalledTimes(1);
		expect(mocks.prefetch.mock.calls[0]?.[0]).not.toHaveProperty(
			"maxOutputSeconds",
		);
	});
});
