import { nanoId } from "@cap/database/helpers";
import * as Db from "@cap/database/schema";
import { Organisations } from "@cap/web-backend/src/Organisations/index";
import { CurrentUser, Organisation, Space, User, Video } from "@cap/web-domain";
import { eq, inArray } from "drizzle-orm";
import type { MySql2Database } from "drizzle-orm/mysql2";
import { Effect, Option } from "effect";
import { expect, it, vi } from "vitest";
import { hasTestDatabase, withTestDatabase } from "./test-database";

let database: MySql2Database;
vi.mock("@cap/database", () => ({ db: () => database }));
vi.mock("@cap/web-backend/src/ImageUploads/index", async () => {
	const { Effect } = await import("effect");
	class ImageUploads extends Effect.Service<ImageUploads>()("ImageUploads", {
		sync: () => ({}),
	}) {}
	return { ImageUploads };
});
vi.mock("@cap/web-backend/src/S3Buckets/index", async () => {
	const { Effect } = await import("effect");
	class S3Buckets extends Effect.Service<S3Buckets>()("S3Buckets", {
		sync: () => ({
			getBucketAccess: () =>
				Effect.succeed([
					{ listObjects: () => Effect.succeed({ Contents: [] }) },
				]),
		}),
	}) {}
	return { S3Buckets };
});
vi.mock("@cap/web-backend/src/Tinybird/index", async () => {
	const { Effect } = await import("effect");
	class Tinybird extends Effect.Service<Tinybird>()("Tinybird", {
		sync: () => ({ deleteData: () => Effect.void }),
	}) {}
	return { Tinybird };
});

const deleteOrganization = (
	id: Organisation.OrganisationId,
	userId: User.UserId,
) =>
	Effect.flatMap(Organisations, (service) => service.softDelete(id)).pipe(
		Effect.provide(Organisations.Default),
		Effect.provideService(CurrentUser, {
			id: userId,
			email: `${userId}@example.com`,
			activeOrganizationId: id,
			iconUrlOrKey: Option.none(),
		}),
		Effect.either,
		Effect.runPromise,
	);

it.runIf(hasTestDatabase)(
	"only lets the owner delete an organization and keeps the other organization intact",
	async () => {
		await withTestDatabase(async (db) => {
			database = db;
			const owner = User.UserId.make(nanoId());
			const member = User.UserId.make(nanoId());
			const target = Organisation.OrganisationId.make(nanoId());
			const kept = Organisation.OrganisationId.make(nanoId());
			await db.insert(Db.users).values(
				[owner, member].map((id) => ({
					id,
					email: `${id}@example.com`,
					activeOrganizationId: target,
					defaultOrgId: target,
				})),
			);

			const seed = async (
				id: Organisation.OrganisationId,
				ownerId: User.UserId,
				userId: User.UserId,
			) => {
				const spaceId = Space.SpaceId.make(nanoId());
				const videoId = Video.VideoId.make(nanoId());
				await db.insert(Db.organizations).values({ id, ownerId, name: id });
				await db
					.insert(Db.organizationMembers)
					.values({ id: nanoId(), organizationId: id, userId, role: "admin" });
				await db.insert(Db.videos).values({ id: videoId, orgId: id, ownerId });
				await db.insert(Db.spaces).values({
					id: spaceId,
					organizationId: id,
					name: "Space",
					createdById: ownerId,
				});
				await db
					.insert(Db.spaceMembers)
					.values({ id: nanoId(), spaceId, userId });
				await db
					.insert(Db.spaceVideos)
					.values({ id: nanoId(), spaceId, videoId, addedById: ownerId });
				return async () => ({
					organizations: await db
						.select()
						.from(Db.organizations)
						.where(eq(Db.organizations.id, id)),
					members: await db
						.select()
						.from(Db.organizationMembers)
						.where(eq(Db.organizationMembers.organizationId, id)),
					videos: await db
						.select()
						.from(Db.videos)
						.where(eq(Db.videos.orgId, id)),
					spaces: await db
						.select()
						.from(Db.spaces)
						.where(eq(Db.spaces.organizationId, id)),
					spaceMembers: await db
						.select()
						.from(Db.spaceMembers)
						.where(eq(Db.spaceMembers.spaceId, spaceId)),
					spaceVideos: await db
						.select()
						.from(Db.spaceVideos)
						.where(eq(Db.spaceVideos.spaceId, spaceId)),
				});
			};
			const readTarget = await seed(target, owner, member);
			const readKept = await seed(kept, member, owner);
			const users = () =>
				db
					.select()
					.from(Db.users)
					.where(inArray(Db.users.id, [owner, member]))
					.orderBy(Db.users.id);
			const before = await readTarget();
			const other = await readKept();
			const accounts = await users();

			expect(await deleteOrganization(target, member)).toMatchObject({
				_tag: "Left",
				left: { _tag: "PolicyDenied" },
			});
			expect(await readTarget()).toEqual(before);
			expect(await readKept()).toEqual(other);
			expect(await users()).toEqual(accounts);

			expect(await deleteOrganization(target, owner)).toMatchObject({
				_tag: "Right",
			});
			expect(await readTarget()).toEqual({
				organizations: [],
				members: [],
				videos: [],
				spaces: [],
				spaceMembers: [],
				spaceVideos: [],
			});
			expect(await readKept()).toEqual(other);
			expect(await users()).toEqual(
				accounts.map((user) => ({
					...user,
					activeOrganizationId: kept,
					defaultOrgId: kept,
					updated_at: expect.any(Date),
				})),
			);
		});
	},
);

it.runIf(hasTestDatabase)(
	"releases, reassigns, and preserves manager-sponsored Pro seats across multiple members when deleting an organization",
	async () => {
		await withTestDatabase(async (db) => {
			database = db;
			const owner = User.UserId.make(nanoId());
			const otherPaidOwner = User.UserId.make(nanoId());
			const sponsoredOwner = User.UserId.make(nanoId());
			const clearedUser = User.UserId.make(nanoId());
			const reassignedUser = User.UserId.make(nanoId());
			const sponsoredUser = User.UserId.make(nanoId());
			const target = Organisation.OrganisationId.make(nanoId());
			const otherPaidOrg = Organisation.OrganisationId.make(nanoId());
			const sponsoredOrg = Organisation.OrganisationId.make(nanoId());

			await db.insert(Db.users).values([
				{
					id: owner,
					email: `${owner}@example.com`,
					stripeSubscriptionId: "sub_deleted",
					activeOrganizationId: target,
					defaultOrgId: target,
				},
				{
					id: otherPaidOwner,
					email: `${otherPaidOwner}@example.com`,
					stripeSubscriptionId: "sub_other_paid",
					activeOrganizationId: otherPaidOrg,
					defaultOrgId: otherPaidOrg,
				},
				{
					id: sponsoredOwner,
					email: `${sponsoredOwner}@example.com`,
					activeOrganizationId: sponsoredOrg,
					defaultOrgId: sponsoredOrg,
				},
				{
					id: clearedUser,
					email: `${clearedUser}@example.com`,
					thirdPartyStripeSubscriptionId: "sub_deleted",
					activeOrganizationId: target,
					defaultOrgId: target,
				},
				{
					id: reassignedUser,
					email: `${reassignedUser}@example.com`,
					thirdPartyStripeSubscriptionId: "sub_deleted",
					activeOrganizationId: target,
					defaultOrgId: target,
				},
				{
					id: sponsoredUser,
					email: `${sponsoredUser}@example.com`,
					thirdPartyStripeSubscriptionId: "sub_manager",
					activeOrganizationId: target,
					defaultOrgId: target,
				},
			]);

			await db.insert(Db.organizations).values([
				{ id: target, ownerId: owner, name: "Target" },
				{ id: otherPaidOrg, ownerId: otherPaidOwner, name: "Other Paid" },
				{ id: sponsoredOrg, ownerId: sponsoredOwner, name: "Sponsored" },
			]);

			await db.insert(Db.organizationMembers).values([
				{
					id: nanoId(),
					organizationId: target,
					userId: clearedUser,
					role: "member",
					hasProSeat: true,
				},
				{
					id: nanoId(),
					organizationId: target,
					userId: reassignedUser,
					role: "member",
					hasProSeat: true,
				},
				{
					id: nanoId(),
					organizationId: target,
					userId: sponsoredUser,
					role: "member",
					hasProSeat: true,
				},
				{
					id: nanoId(),
					organizationId: otherPaidOrg,
					userId: reassignedUser,
					role: "member",
					hasProSeat: true,
				},
				{
					id: nanoId(),
					organizationId: sponsoredOrg,
					userId: sponsoredUser,
					role: "member",
					hasProSeat: true,
				},
			]);

			expect(await deleteOrganization(target, owner)).toMatchObject({
				_tag: "Right",
			});

			const rows = await db
				.select({
					id: Db.users.id,
					thirdPartyStripeSubscriptionId:
						Db.users.thirdPartyStripeSubscriptionId,
				})
				.from(Db.users)
				.where(
					inArray(Db.users.id, [clearedUser, reassignedUser, sponsoredUser]),
				);
			const byId = new Map(
				rows.map((row) => [row.id, row.thirdPartyStripeSubscriptionId]),
			);
			expect(byId.get(clearedUser)).toBeNull();
			expect(byId.get(reassignedUser)).toBe("sub_other_paid");
			expect(byId.get(sponsoredUser)).toBe("sub_manager");
		});
	},
);
