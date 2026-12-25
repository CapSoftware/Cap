import type { Effect as EffectTypes } from "effect";
import { NextRequest } from "next/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	view: "allowed",
	viewerId: "owner" as string | null,
	query: vi.fn(),
}));

vi.mock("@cap/web-backend", async () => {
	const { CurrentUser, Organisation, Policy, User, Video } = await import(
		"@cap/web-domain"
	);
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const { Effect, Option } = await import("effect");
	const database = drizzle(mocks.query);
	return {
		Database: Effect.succeed({
			use: <T>(query: (db: typeof database) => PromiseLike<T>) =>
				Effect.tryPromise(() => Promise.resolve(query(database))),
		}),
		provideOptionalAuth: (effect: EffectTypes.Effect<unknown>) =>
			mocks.viewerId
				? effect.pipe(
						Effect.provideService(CurrentUser, {
							id: User.UserId.make(mocks.viewerId),
							email: "viewer@example.com",
							activeOrganizationId: Organisation.OrganisationId.make("active"),
							iconUrlOrKey: Option.none(),
						}),
					)
				: effect,
		Videos: Effect.succeed({
			getByIdForViewing: (id: string) => {
				if (mocks.view === "denied") {
					return Effect.fail(new Policy.PolicyDeniedError());
				}
				if (mocks.view === "password-required") {
					return Effect.fail(
						new Video.VerifyVideoPasswordError({
							id: Video.VideoId.make(id),
							cause: "not-provided",
						}),
					);
				}
				if (mocks.view === "missing") return Effect.succeed(Option.none());
				return Effect.succeed(
					Option.some([{ id, ownerId: "owner", orgId: "recording-org" }]),
				);
			},
		}),
	};
});
vi.mock("@/lib/server", async () => {
	const { HttpApiBuilder, HttpServer } = await import("@effect/platform");
	const { Layer } = await import("effect");
	return {
		apiToHandler: (api: Parameters<typeof Layer.mergeAll>[0]) =>
			HttpApiBuilder.toWebHandler(
				Layer.mergeAll(api, HttpServer.layerContext) as never,
			).handler,
	};
});

import { GET } from "@/app/api/video/domain-info/route";

describe("video domain information", () => {
	const request = () =>
		new NextRequest("https://cap.test/api/video/domain-info?videoId=video");

	beforeEach(() => {
		mocks.view = "allowed";
		mocks.viewerId = "owner";
		mocks.query.mockReset();
	});

	it("returns the existing error response when the video ID is missing", async () => {
		const response = await GET(
			new NextRequest("https://cap.test/api/video/domain-info"),
		);

		expect(response.status).toBe(400);
		expect(response.headers.get("cache-control")).toBe("private, no-store");
		expect(await response.json()).toEqual({ error: "Video ID is required" });
	});

	it.each(["missing", "denied", "password-required"])(
		"returns not found for %s videos",
		async (view) => {
			mocks.view = view;
			const response = await GET(request());

			expect(response.status).toBe(404);
			expect(response.headers.get("cache-control")).toBe("private, no-store");
			expect(await response.json()).toEqual({ error: "Video not found" });
			expect(mocks.query).not.toHaveBeenCalled();
		},
	);

	it.each(["member", null])(
		"keeps workspace metadata private from an authorized viewer (%s)",
		async (viewerId) => {
			mocks.viewerId = viewerId;

			const response = await GET(request());

			expect(response.status).toBe(200);
			expect(await response.json()).toEqual({
				customDomain: null,
				domainVerified: false,
			});
			expect(mocks.query).not.toHaveBeenCalled();
		},
	);

	it("returns only the verified domain of the recording's workspace to its owner", async () => {
		mocks.query.mockResolvedValue({
			rows: [["video.example.com", "2026-01-01 00:00:00"]],
		});

		const response = await GET(request());

		expect(response.status).toBe(200);
		expect(response.headers.get("cache-control")).toBe("private, no-store");
		expect(await response.json()).toEqual({
			customDomain: "video.example.com",
			domainVerified: true,
		});
		expect(mocks.query).toHaveBeenCalledTimes(1);
		expect(mocks.query).toHaveBeenCalledWith(
			expect.stringContaining(
				"`organizations`.`id` = ? and `organizations`.`tombstoneAt` is null",
			),
			["recording-org", 1],
			expect.anything(),
		);
	});

	it("keeps an unverified domain private", async () => {
		mocks.query.mockResolvedValue({ rows: [["unverified.example.com", null]] });

		const response = await GET(request());

		expect(response.status).toBe(200);
		expect(await response.json()).toEqual({
			customDomain: null,
			domainVerified: false,
		});
	});
});
