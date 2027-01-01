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
	serverEnv: () => ({ WEB_URL: "http://localhost" }),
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
	return {
		Database,
		Videos: Context.GenericTag("mobile-archived-caps-test/Videos"),
		ImageUploads: Context.GenericTag("mobile-archived-caps-test/ImageUploads"),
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

const id = () => randomUUID().replaceAll("-", "").slice(0, 15);

async function library(params = "") {
	const response = await GET(
		new Request(`http://localhost/api/mobile/caps${params}`),
	);
	expect(response.status).toBe(200);
	return response.json();
}

describe.runIf(hasTestDatabase)("archived Caps in the mobile library", () => {
	it("leaves archived Caps out of My Caps, folders and their totals", () =>
		withTestDatabase(async (db) => {
			fixture.database = db;
			fixture.userId = id();
			const ownerId = fixture.userId as never;
			const folderId = id();
			await db.insert(Db.users).values({
				id: ownerId,
				email: `${fixture.userId}@example.com`,
				activeOrganizationId: ownerId,
			});
			await db
				.insert(Db.organizations)
				.values({ id: ownerId, name: "Acme", ownerId });
			await db.insert(Db.folders).values({
				id: folderId as never,
				name: "Demos",
				organizationId: ownerId,
				createdById: ownerId,
			});
			await db.insert(Db.videos).values(
				[
					{ name: "Kept", folderId: null, archivedAt: null },
					{ name: "Archived", folderId: null, archivedAt: new Date() },
					{ name: "Kept in folder", folderId, archivedAt: null },
					{ name: "Archived in folder", folderId, archivedAt: new Date() },
				].map((video) => ({
					...video,
					id: id() as never,
					folderId: video.folderId as never,
					ownerId,
					orgId: ownerId,
				})),
			);

			const root = await library();
			expect(root.caps.map((cap: { title: string }) => cap.title)).toEqual([
				"Kept",
			]);
			expect(root).toMatchObject({ total: 1 });
			expect(root.folders).toMatchObject([{ name: "Demos", videoCount: 1 }]);

			const folder = await library(`?folderId=${folderId}`);
			expect(folder.caps.map((cap: { title: string }) => cap.title)).toEqual([
				"Kept in folder",
			]);
		}));
});
