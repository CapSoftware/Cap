import { nanoId } from "@cap/database/helpers";
import * as Db from "@cap/database/schema";
import { Comment, Organisation, User, Video } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import type { MySql2Database } from "drizzle-orm/mysql2";
import { describe, expect, it, vi } from "vitest";
import { hasTestDatabase, withTestDatabase } from "./test-database";

const fixture = vi.hoisted(() => ({ database: undefined as unknown }));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", () => ({ db: () => fixture.database }));

import {
	createAnonymousViewNotification,
	createNotification,
} from "@/lib/Notification";

const setup = async (database: MySql2Database) => {
	fixture.database = database;
	const createUser = async (
		activeOrganizationId: Organisation.OrganisationId,
	) => {
		const id = User.UserId.make(nanoId());
		await database
			.insert(Db.users)
			.values({ id, email: `${id}@example.com`, activeOrganizationId });
		return id;
	};
	const createOrganization = async (
		ownerId: User.UserId,
		memberId?: User.UserId,
	) => {
		const id = Organisation.OrganisationId.make(nanoId());
		await database
			.insert(Db.organizations)
			.values({ id, ownerId, name: "Organization" });
		if (memberId)
			await database.insert(Db.organizationMembers).values({
				id: nanoId(),
				organizationId: id,
				userId: memberId,
				role: "member",
			});
		return id;
	};
	const activeOrgId = Organisation.OrganisationId.make(nanoId());
	const videoId = Video.VideoId.make(nanoId());
	const createVideo = (
		ownerId: User.UserId,
		orgId: Organisation.OrganisationId,
	) => database.insert(Db.videos).values({ id: videoId, ownerId, orgId });
	const filedUnder = async (recipientId: User.UserId) =>
		(
			await database
				.select({ orgId: Db.notifications.orgId })
				.from(Db.notifications)
				.where(eq(Db.notifications.recipientId, recipientId))
		).map(({ orgId }) => orgId);
	return {
		activeOrgId,
		videoId,
		createUser,
		createOrganization,
		createVideo,
		filedUnder,
	};
};

describe.runIf(hasTestDatabase)("notification organization", () => {
	it("files an owner's notifications under the Cap's organization", async () => {
		await withTestDatabase(async (database) => {
			const test = await setup(database);
			const ownerId = await test.createUser(test.activeOrgId);
			const viewerId = await test.createUser(test.activeOrgId);
			const videoOrgId = await test.createOrganization(viewerId, ownerId);
			await test.createVideo(ownerId, videoOrgId);

			await createNotification({
				type: "view",
				videoId: test.videoId,
				authorId: viewerId,
			});
			await createAnonymousViewNotification({
				videoId: test.videoId,
				sessionId: "session",
				anonName: "Anonymous Otter",
				location: null,
			});

			expect(await test.filedUnder(ownerId)).toEqual([videoOrgId, videoOrgId]);
		});
	});

	it("files a notification under the active organization when the owner has left the Cap's", async () => {
		await withTestDatabase(async (database) => {
			const test = await setup(database);
			const ownerId = await test.createUser(test.activeOrgId);
			const viewerId = await test.createUser(test.activeOrgId);
			await test.createVideo(ownerId, await test.createOrganization(viewerId));

			await createNotification({
				type: "view",
				videoId: test.videoId,
				authorId: viewerId,
			});

			expect(await test.filedUnder(ownerId)).toEqual([test.activeOrgId]);
		});
	});

	it.each(["member", "outside commenter"])(
		"files a reply where the %s can see it",
		async (role) => {
			await withTestDatabase(async (database) => {
				const test = await setup(database);
				const ownerId = await test.createUser(test.activeOrgId);
				const commenterId = await test.createUser(test.activeOrgId);
				const videoOrgId = await test.createOrganization(
					ownerId,
					role === "member" ? commenterId : undefined,
				);
				await test.createVideo(ownerId, videoOrgId);
				const parentCommentId = Comment.CommentId.make(nanoId());
				await database.insert(Db.comments).values({
					id: parentCommentId,
					type: "text",
					content: "Hello",
					authorId: commenterId,
					videoId: test.videoId,
				});

				await createNotification({
					type: "reply",
					videoId: test.videoId,
					authorId: ownerId,
					parentCommentId,
					comment: { id: nanoId(), content: "Thanks" },
				});

				expect(await test.filedUnder(commenterId)).toEqual([
					role === "member" ? videoOrgId : test.activeOrgId,
				]);
			});
		},
	);
});
