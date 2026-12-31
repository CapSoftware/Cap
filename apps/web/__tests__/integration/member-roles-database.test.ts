import { nanoId } from "@cap/database/helpers";
import * as Db from "@cap/database/schema";
import { Folders } from "@cap/web-backend/src/Folders/index";
import {
	CurrentUser,
	Folder,
	Organisation,
	Space,
	User,
} from "@cap/web-domain";
import { eq } from "drizzle-orm";
import type { MySql2Database } from "drizzle-orm/mysql2";
import { Effect, Option } from "effect";
import { expect, it, vi } from "vitest";
import { updateOrganizationMemberRole } from "@/actions/organization/update-member-role";
import { setSpaceMembers } from "@/app/(org)/dashboard/spaces/[spaceId]/actions";
import { hasTestDatabase, withTestDatabase } from "./test-database";

let database: MySql2Database;
let viewer: User.UserId;
vi.mock("@cap/database", () => ({ db: () => database }));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: viewer }),
}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));

it.runIf(hasTestDatabase)(
	"checks organization, space and personal folder permissions separately",
	() =>
		withTestDatabase(async (db) => {
			database = db;
			const owner = User.UserId.make(nanoId());
			const member = User.UserId.make(nanoId());
			const spaceAdmin = User.UserId.make(nanoId());
			const target = User.UserId.make(nanoId());
			const organizationId = Organisation.OrganisationId.make(nanoId());
			const spaceId = Space.SpaceId.make(nanoId());
			const folderId = Folder.FolderId.make(nanoId());
			const memberId = nanoId();
			await db.insert(Db.users).values(
				[owner, member, target, spaceAdmin].map((id) => ({
					id,
					email: `${id}@example.com`,
					activeOrganizationId: organizationId,
				})),
			);
			await db
				.insert(Db.organizations)
				.values({ id: organizationId, name: "Test", ownerId: owner });
			await db.insert(Db.organizationMembers).values([
				{ id: memberId, organizationId, userId: target, role: "member" },
				{ id: nanoId(), organizationId, userId: member, role: "member" },
				{ id: nanoId(), organizationId, userId: spaceAdmin, role: "member" },
			]);
			await db.insert(Db.spaces).values({
				id: spaceId,
				organizationId,
				name: "Team",
				createdById: owner,
			});
			await db.insert(Db.spaceMembers).values([
				{ id: nanoId(), spaceId, userId: owner, role: "admin" },
				{ id: nanoId(), spaceId, userId: member, role: "member" },
				{ id: nanoId(), spaceId, userId: spaceAdmin, role: "admin" },
			]);
			await db.insert(Db.folders).values({
				id: folderId,
				organizationId,
				name: "Notes",
				createdById: member,
			});
			const read = async () => ({
				members: await db
					.select()
					.from(Db.organizationMembers)
					.where(eq(Db.organizationMembers.organizationId, organizationId))
					.orderBy(Db.organizationMembers.id),
				space: await db
					.select()
					.from(Db.spaceMembers)
					.where(eq(Db.spaceMembers.spaceId, spaceId))
					.orderBy(Db.spaceMembers.id),
				folders: await db
					.select()
					.from(Db.folders)
					.where(eq(Db.folders.organizationId, organizationId)),
			});
			const before = await read();
			const promote = () =>
				updateOrganizationMemberRole(memberId, organizationId, "admin");
			const clear = () =>
				setSpaceMembers({ spaceId, userIds: [], role: "member" });
			const rename = (id: User.UserId) =>
				Effect.flatMap(Folders, (folders) =>
					folders.update({ id: folderId, name: "Drafts" }),
				).pipe(
					Effect.provide(Folders.Default),
					Effect.provideService(CurrentUser, {
						id,
						email: `${id}@example.com`,
						activeOrganizationId: organizationId,
						iconUrlOrKey: Option.none(),
					}),
					Effect.either,
					Effect.runPromise,
				);
			viewer = member;
			await expect(promote()).rejects.toThrow(/admin|owner/i);
			await expect(clear()).rejects.toThrow(/admin|owner/i);
			expect(await rename(owner)).toMatchObject({
				_tag: "Left",
				left: { _tag: "PolicyDenied" },
			});
			expect(await read()).toEqual(before);
			viewer = spaceAdmin;
			await expect(promote()).rejects.toThrow(/admin|owner/i);
			expect(await read()).toEqual(before);
			await clear();
			viewer = owner;
			await promote();
			expect(await rename(member)).toMatchObject({ _tag: "Right" });
			expect(await read()).toEqual({
				members: before.members.map((row) =>
					row.id === memberId
						? { ...row, role: "admin", updatedAt: expect.any(Date) }
						: row,
				),
				space: [
					expect.objectContaining({ spaceId, userId: owner, role: "admin" }),
				],
				folders: before.folders.map((row) => ({
					...row,
					name: "Drafts",
					updatedAt: expect.any(Date),
				})),
			});
		}),
);
