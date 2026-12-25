import type { NextRequest } from "next/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	user: { id: "owner-1" } as { id: string } | null,
	video: null as Record<string, unknown> | null,
	startAiGeneration: vi.fn(),
	isAiGenerationEnabled: vi.fn(),
	retryLimited: vi.fn(),
	ownerLookups: 0,
}));

vi.mock("@cap/database", () => ({
	db: () => ({
		select: (fields?: unknown) => ({
			from: () => ({
				where: () => {
					const rows = fields
						? [{ email: "owner@cap.test", stripeSubscriptionStatus: "active" }]
						: mocks.video
							? [mocks.video]
							: [];
					return Object.assign(Promise.resolve(rows), {
						limit: async () => {
							mocks.ownerLookups++;
							return rows;
						},
					});
				},
			}),
		}),
	}),
}));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => mocks.user,
}));
vi.mock("@cap/web-backend", async () => {
	const { Context } = await import("effect");
	return {
		provideOptionalAuth: <T>(effect: T) => effect,
		Videos: Context.GenericTag("Videos"),
	};
});
vi.mock("@/lib/server", async () => {
	const { Effect, Option } = await import("effect");
	const { Videos } = (await import("@cap/web-backend")) as unknown as {
		Videos: import("effect").Context.Tag<
			unknown,
			{
				getByIdForViewing: () => import("effect").Effect.Effect<
					import("effect").Option.Option<readonly [Record<string, unknown>]>
				>;
			}
		>;
	};
	return {
		runPromiseExit: <A, E>(effect: import("effect").Effect.Effect<A, E>) =>
			Effect.runPromiseExit(
				Effect.provideService(effect, Videos, {
					getByIdForViewing: () =>
						Effect.succeed(
							mocks.video
								? Option.some([
										{
											...mocks.video,
											metadata: Option.fromNullable(mocks.video.metadata),
											transcriptionStatus: Option.fromNullable(
												mocks.video.transcriptionStatus,
											),
										},
									] as const)
								: Option.none(),
						),
				}),
			),
	};
});
vi.mock("@/lib/generate-ai", () => ({
	startAiGeneration: mocks.startAiGeneration,
}));
vi.mock("@/lib/processing-retry-limit", () => ({
	PROCESSING_RETRY_RATE_MESSAGE: "Too many processing retries.",
	processingRetryLimited: mocks.retryLimited,
}));
vi.mock("@/utils/flags", () => ({
	isAiGenerationEnabled: mocks.isAiGenerationEnabled,
}));

const { GET } = await import("@/app/api/video/ai/route");

const request = (headers: Record<string, string> = {}) =>
	({
		url: "https://cap.test/api/video/ai?videoId=video-1",
		headers: new Headers(headers),
	}) as NextRequest;

const videoWithStatus = (aiGenerationStatus: string) => ({
	id: "video-1",
	ownerId: "owner-1",
	transcriptionStatus: "COMPLETE",
	metadata: { aiGenerationStatus },
});

beforeEach(() => {
	mocks.user = { id: "owner-1" };
	mocks.video = null;
	mocks.ownerLookups = 0;
	mocks.startAiGeneration.mockReset();
	mocks.startAiGeneration.mockResolvedValue({
		success: true,
		message: "AI generation workflow started",
	});
	mocks.isAiGenerationEnabled.mockReset();
	mocks.isAiGenerationEnabled.mockResolvedValue(true);
	mocks.retryLimited.mockReset();
	mocks.retryLimited.mockResolvedValue(false);
});

describe("GET /api/video/ai retry", () => {
	it.each(["ERROR", "SKIPPED"])(
		"does not start generation for a viewer who is not the owner (%s)",
		async (status) => {
			mocks.video = videoWithStatus(status);
			mocks.user = { id: "viewer-1" };

			const response = await GET(request());

			expect(response.status).toBe(403);
			await expect(response.json()).resolves.toMatchObject({
				processing: false,
			});
			expect(mocks.startAiGeneration).not.toHaveBeenCalled();
			expect(mocks.isAiGenerationEnabled).not.toHaveBeenCalled();
			expect(mocks.ownerLookups).toBe(0);
		},
	);

	it("starts generation only for requests from Cap itself", async () => {
		mocks.video = videoWithStatus("ERROR");

		const other = await GET(request({ "sec-fetch-site": "cross-site" }));
		expect(other.status).toBe(403);
		expect(mocks.startAiGeneration).not.toHaveBeenCalled();

		const own = await GET(request({ "sec-fetch-site": "same-origin" }));
		expect(own.status).toBe(200);
		expect(mocks.startAiGeneration).toHaveBeenCalledOnce();
	});

	it("starts generation for the owner", async () => {
		mocks.video = videoWithStatus("ERROR");

		const response = await GET(request());

		expect(response.status).toBe(200);
		await expect(response.json()).resolves.toMatchObject({
			processing: true,
			aiGenerationStatus: "QUEUED",
		});
		expect(mocks.startAiGeneration).toHaveBeenCalledWith("video-1", "owner-1");
		expect(mocks.retryLimited).toHaveBeenCalledWith(
			"owner-1",
			expect.any(Headers),
		);
	});

	it("does not start generation once the owner's retries are limited", async () => {
		mocks.video = videoWithStatus("SKIPPED");
		mocks.retryLimited.mockResolvedValue(true);

		const response = await GET(request());

		expect(response.status).toBe(429);
		await expect(response.json()).resolves.toMatchObject({
			processing: false,
			aiGenerationStatus: "SKIPPED",
		});
		expect(mocks.startAiGeneration).not.toHaveBeenCalled();
	});

	it.each(["QUEUED", "PROCESSING"])(
		"still reports %s progress to a viewer who is not the owner",
		async (status) => {
			mocks.video = videoWithStatus(status);
			mocks.user = { id: "viewer-1" };

			const response = await GET(request());

			expect(response.status).toBe(200);
			await expect(response.json()).resolves.toMatchObject({
				processing: true,
				aiGenerationStatus: status,
			});
			expect(mocks.startAiGeneration).not.toHaveBeenCalled();
		},
	);

	it("still returns finished AI metadata to a viewer who is not the owner", async () => {
		mocks.video = {
			...videoWithStatus("COMPLETE"),
			metadata: {
				aiGenerationStatus: "COMPLETE",
				summary: "Summary",
				aiTitle: "Title",
			},
		};
		mocks.user = { id: "viewer-1" };

		const response = await GET(request());

		expect(response.status).toBe(200);
		await expect(response.json()).resolves.toMatchObject({
			processing: false,
			summary: "Summary",
			title: "Title",
		});
		expect(mocks.startAiGeneration).not.toHaveBeenCalled();
	});
});
