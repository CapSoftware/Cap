import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import {
	CurrentUser,
	DatabaseError,
	HttpAuthMiddleware,
	Organisation,
	User,
	type Video,
} from "@cap/web-domain";
import { type HttpApi, HttpApiBuilder, HttpServer } from "@effect/platform";
import { Effect, Layer, Option } from "effect";
import { describe, expect, it, vi } from "vitest";
import {
	Database,
	type DbClient,
} from "../../../../packages/web-backend/src/Database";
import { hasTestDatabase, withTestDatabase } from "./test-database";

const fixture = vi.hoisted(() => ({
	database: undefined as unknown,
	userId: "",
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/env", () => ({
	buildEnv: {},
	serverEnv: () => ({
		WEB_URL: "http://localhost",
		NEXTAUTH_SECRET: "synthetic-test-secret-that-is-long-enough",
	}),
}));
vi.mock("@cap/database", () => ({ db: () => fixture.database }));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({
		id: fixture.userId,
		activeOrganizationId: fixture.userId,
	}),
}));
vi.mock("@cap/database/auth/auth-options", () => ({ authOptions: () => ({}) }));
vi.mock("@cap/database/emails/config", () => ({ sendEmail: vi.fn() }));
vi.mock("@/app/(org)/dashboard/analytics/data", () => ({}));
vi.mock("@/lib/account-deletion-request", () => ({}));
vi.mock("@/lib/desktop-segments-finalization", () => ({}));
vi.mock("@/lib/Notification", () => ({}));
vi.mock("@/lib/sync-video-storage-names", () => ({}));
vi.mock("@/lib/video-processing", () => ({}));
vi.mock("@/workflows/import-loom-video", () => ({}));
vi.mock("workflow/api", () => ({}));
vi.mock("@cap/web-backend", async () => {
	const { Context } = await import("effect");
	const { Database } = await import(
		"../../../../packages/web-backend/src/Database"
	);
	const { resolveEffectiveVideoRules } = await import(
		"../../../../packages/web-backend/src/Videos/EffectiveVideoRules"
	);
	return {
		Database,
		makeCurrentUserLayer: () => Layer.empty,
		resolveEffectiveVideoRules,
		Videos: Context.GenericTag("edited-cap-date-test/Videos"),
		ImageUploads: Context.GenericTag("edited-cap-date-test/ImageUploads"),
	};
});
vi.mock("@/lib/server", async () => {
	const { Videos, ImageUploads } = await import("@cap/web-backend");
	return {
		apiToHandler: (
			api: Layer.Layer<HttpApi.Api, never, Database | HttpAuthMiddleware>,
		) =>
			HttpApiBuilder.toWebHandler(
				api.pipe(
					Layer.provide(
						Layer.succeed(
							Database,
							Database.make({
								use: (callback) =>
									Effect.tryPromise({
										try: () => callback(fixture.database as DbClient),
										catch: (cause) => new DatabaseError({ cause }),
									}),
							}),
						),
					),
					Layer.provide(
						Layer.mock(Videos, {
							_tag: "Videos",
							getAnalytics: () => Effect.succeed({ count: 0 }),
							getAnalyticsBulkForOwner: (ids: readonly Video.VideoId[]) =>
								Effect.succeed(ids.map(() => ({ count: 0 }))),
						}),
					),
					Layer.provide(Layer.mock(ImageUploads, { _tag: "ImageUploads" })),
					Layer.provide(
						Layer.succeed(
							HttpAuthMiddleware,
							Effect.sync(() =>
								CurrentUser.of({
									id: User.UserId.make(fixture.userId),
									email: "owner@example.com",
									activeOrganizationId: Organisation.OrganisationId.make(
										fixture.userId,
									),
									iconUrlOrKey: Option.none(),
								}),
							),
						),
					),
					Layer.merge(HttpServer.layerContext),
				),
			).handler,
	};
});

const { GET } = await import("@/app/api/mobile/[...route]/route");
const { searchDashboardVideos } = await import(
	"@/app/(org)/dashboard/_components/Navbar/search"
);

const id = () => randomUUID().replaceAll("-", "").slice(0, 15);

describe.runIf(hasTestDatabase)("a Cap with an edited date", () => {
	it("shows that date in dashboard search and the mobile app", () =>
		withTestDatabase(async (db) => {
			fixture.database = db;
			fixture.userId = id();
			const ownerId = fixture.userId as never;
			const videoId = id();
			const editedDate = "2024-03-05T09:30:00.000Z";
			await db.insert(Db.users).values({
				id: ownerId,
				email: `${fixture.userId}@example.com`,
				activeOrganizationId: ownerId,
			});
			await db
				.insert(Db.organizations)
				.values({ id: ownerId, name: "Acme", ownerId });
			await db.insert(Db.videos).values({
				id: videoId as never,
				ownerId,
				orgId: ownerId,
				name: "Kickoff",
				metadata: { customCreatedAt: editedDate },
			});

			const response = await GET(
				new Request("http://localhost/api/mobile/caps"),
			);
			const library = await response.json();
			expect(library.caps).toMatchObject([
				{ id: videoId, createdAt: editedDate },
			]);
			const cap = await GET(
				new Request(`http://localhost/api/mobile/caps/${videoId}`),
			);
			expect((await cap.json()).cap).toMatchObject({ createdAt: editedDate });
			expect(await searchDashboardVideos("Kickoff")).toMatchObject({
				videos: [{ id: videoId, createdAt: editedDate }],
			});
		}));
});
