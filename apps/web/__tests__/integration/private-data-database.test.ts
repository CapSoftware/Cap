import { nanoId } from "@cap/database/helpers";
import * as Db from "@cap/database/schema";
import type { ImageUploads as ImageUploadsService } from "@cap/web-backend";
import { Organisation, User, Video } from "@cap/web-domain";
import { count, eq, inArray } from "drizzle-orm";
import type { MySql2Database } from "drizzle-orm/mysql2";
import type { Effect as RequestEffect } from "effect/Effect";
import type { NextRequest } from "next/server";
import { describe, expect, it, vi } from "vitest";
import { GET } from "@/app/api/notifications/route";
import { getMcpCap } from "@/lib/mcp-data";
import {
	listAdminMessengerConversations,
	requireAdminViewer,
} from "@/lib/messenger/data";
import { hasTestDatabase, withTestDatabase } from "./test-database";

let database: MySql2Database;
let viewer: {
	id: User.UserId;
	email: string;
	activeOrganizationId: Organisation.OrganisationId;
};
vi.mock("server-only", () => ({}));
vi.mock("@cap/database", () => ({ db: () => database }));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => viewer,
}));
vi.mock("next/headers", () => ({ cookies: async () => new Map() }));
vi.mock("@/lib/messenger/constants", () => ({
	MESSENGER_ADMIN_EMAIL: "admin@example.com",
	MESSENGER_ANON_COOKIE: "anon",
}));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({ WEB_URL: "https://example.com" }),
}));
vi.mock("@cap/web-backend", async () => {
	const { Effect } = await import("effect");
	class ImageUploads extends Effect.Service<ImageUploads>()("ImageUploads", {
		sync: () => ({}),
	}) {}
	return { ImageUploads };
});
vi.mock("@/lib/server", async () => {
	const { Effect } = await import("effect");
	const { ImageUploads } = await import("@cap/web-backend");
	return {
		runPromise: <A, E>(effect: RequestEffect<A, E, ImageUploadsService>) =>
			Effect.runPromise(Effect.provide(effect, ImageUploads.Default)),
	};
});

describe.runIf(hasTestDatabase)("Private data", () => {
	it("limits the support inbox to the support administrator", () =>
		withTestDatabase(async (db) => {
			database = db;
			const activeOrganizationId = Organisation.OrganisationId.make(nanoId());
			const admin = {
				id: User.UserId.make(nanoId()),
				email: "admin@example.com",
				activeOrganizationId,
			};
			const member = {
				id: User.UserId.make(nanoId()),
				email: `${nanoId()}@example.com`,
				activeOrganizationId,
			};
			await db.insert(Db.users).values(member);
			const id = nanoId();
			await db
				.insert(Db.messengerConversations)
				.values({ id, userId: member.id, agent: "Millie" });
			const read = () =>
				db
					.select()
					.from(Db.messengerConversations)
					.where(eq(Db.messengerConversations.id, id));
			const before = await read();
			viewer = member;
			await expect(requireAdminViewer()).rejects.toThrow(/unauthorized/i);
			await expect(listAdminMessengerConversations()).rejects.toThrow(
				/unauthorized/i,
			);
			viewer = admin;
			expect((await requireAdminViewer()).user.id).toBe(admin.id);
			const [total] = await db
				.select({ rows: count() })
				.from(Db.messengerConversations);
			const inbox = await listAdminMessengerConversations(total?.rows);
			expect(inbox.conversations).toContainEqual(
				expect.objectContaining({
					id,
					userId: member.id,
					userEmail: member.email,
				}),
			);
			expect(await read()).toEqual(before);
		}));

	it("returns each Cap to its owner and each notification to its recipient", () =>
		withTestDatabase(async (db) => {
			database = db;
			const orgId = Organisation.OrganisationId.make(nanoId());
			const person = () => ({
				id: User.UserId.make(nanoId()),
				email: `${nanoId()}@example.com`,
				activeOrganizationId: orgId,
			});
			const first = person();
			const second = person();
			await db.insert(Db.users).values([first, second]);
			await db
				.insert(Db.organizations)
				.values({ id: orgId, name: "Test", ownerId: first.id });
			await db.insert(Db.organizationMembers).values({
				id: nanoId(),
				organizationId: orgId,
				userId: second.id,
				role: "member",
			});
			const seed = async (recipientId: User.UserId) => {
				const videoId = Video.VideoId.make(nanoId());
				const id = nanoId();
				await db
					.insert(Db.videos)
					.values({ id: videoId, orgId, ownerId: recipientId, public: false });
				await db.insert(Db.notifications).values({
					id,
					orgId,
					recipientId,
					type: "anon_view",
					data: { videoId },
				});
				return { id, videoId };
			};
			const a = await seed(first.id);
			const b = await seed(second.id);
			const read = async () => ({
				videos: await db
					.select()
					.from(Db.videos)
					.where(eq(Db.videos.orgId, orgId))
					.orderBy(Db.videos.id),
				notifications: await db
					.select()
					.from(Db.notifications)
					.where(inArray(Db.notifications.id, [a.id, b.id]))
					.orderBy(Db.notifications.id),
			});
			const before = await read();
			for (const [user, own, other] of [
				[first, a, b],
				[second, b, a],
			] as const) {
				viewer = user;
				expect(await getMcpCap(user.id, own.videoId)).toMatchObject({
					id: own.videoId,
				});
				expect(await getMcpCap(user.id, other.videoId)).toBeNull();
				const response = await GET({
					nextUrl: new URL("http://localhost/api/notifications"),
				} as unknown as NextRequest);
				expect(response.status).toBe(200);
				expect(await response.json()).toMatchObject({
					notifications: [own],
					count: { view: 1 },
				});
				expect(await read()).toEqual(before);
			}
		}));
});
