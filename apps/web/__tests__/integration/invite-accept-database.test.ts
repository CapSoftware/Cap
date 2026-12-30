import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import { Organisation, Space, User } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { createPool, type Pool } from "mysql2/promise";
import { NextRequest } from "next/server";
import {
	afterAll,
	beforeAll,
	beforeEach,
	describe,
	expect,
	it,
	vi,
} from "vitest";

const fixture = vi.hoisted(() => ({
	database: undefined as unknown,
	userId: "",
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: () => fixture.database,
}));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({ WEB_URL: "https://cap.example" }),
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
}));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => {
		const [user] = await database()
			.select()
			.from(Db.users)
			.where(eq(Db.users.id, User.UserId.make(fixture.userId)));
		return user ?? null;
	},
}));

vi.mock("next/navigation", () => ({
	notFound: () => {
		throw new Error("NOT_FOUND");
	},
	redirect: (to: string) => {
		throw new Error(`REDIRECT ${to}`);
	},
}));

const { POST: accept } = await import("@/app/api/invite/accept/route");
const { POST: decline } = await import("@/app/api/invite/decline/route");
const { default: InvitePage } = await import(
	"@/app/(org)/invite/[inviteId]/page"
);

const databaseUrl = process.env.CAP_INFRA_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;

const answer = async (
	route: typeof accept,
	userId: User.UserId,
	inviteId: string,
) => {
	fixture.userId = userId;
	const response = await route(
		new NextRequest("https://cap.example/api/invite", {
			method: "POST",
			headers: { "Content-Type": "application/json" },
			body: JSON.stringify({ inviteId }),
		}),
	);
	return response.status;
};

const createUser = async (email: string, subscribed = false) => {
	const userId = User.UserId.make(id());
	await database()
		.insert(Db.users)
		.values({
			id: userId,
			email,
			activeOrganizationId: Organisation.OrganisationId.make(""),
			...(subscribed
				? {
						stripeSubscriptionId: `sub_${id()}`,
						stripeSubscriptionStatus: "active",
						inviteQuota: 5,
					}
				: {}),
		});
	return userId;
};

const addMember = (
	organizationId: Organisation.OrganisationId,
	userId: User.UserId,
	role: "owner" | "member",
) =>
	database()
		.insert(Db.organizationMembers)
		.values({ id: id(), organizationId, userId, role });

const createOrganization = async (ownerId: User.UserId) => {
	const organizationId = Organisation.OrganisationId.make(id());
	await database()
		.insert(Db.organizations)
		.values({ id: organizationId, name: "Team", ownerId });
	await addMember(organizationId, ownerId, "owner");
	return organizationId;
};

const invite = async (
	organizationId: Organisation.OrganisationId,
	invitedByUserId: User.UserId,
	invitedEmail: string,
	status = "pending",
) => {
	const inviteId = id();
	await database().insert(Db.organizationInvites).values({
		id: inviteId,
		organizationId,
		invitedEmail,
		invitedByUserId,
		role: "member",
		status,
	});
	return inviteId;
};

const inviteExists = async (inviteId: string) =>
	(
		await database()
			.select({ id: Db.organizationInvites.id })
			.from(Db.organizationInvites)
			.where(eq(Db.organizationInvites.id, inviteId))
	).length === 1;

const membershipsOf = (userId: User.UserId) =>
	database()
		.select({
			organizationId: Db.organizationMembers.organizationId,
			hasProSeat: Db.organizationMembers.hasProSeat,
		})
		.from(Db.organizationMembers)
		.where(eq(Db.organizationMembers.userId, userId));

describe.runIf(Boolean(databaseUrl))(
	"answering an invite against a real database",
	() => {
		let pool: Pool;
		let ownerId: User.UserId;
		let organizationId: Organisation.OrganisationId;
		let email: string;
		let personId: User.UserId;

		beforeAll(async () => {
			if (!databaseUrl) throw new Error("Missing isolated test database URL.");
			const url = new URL(databaseUrl);
			if (
				url.protocol !== "mysql:" ||
				!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
				!/^\/cap_infra_[a-z0-9_]+$/.test(url.pathname)
			)
				throw new Error("These tests require a session-scoped local database.");
			pool = createPool({ uri: databaseUrl, connectionLimit: 2 });
			fixture.database = drizzle(pool);
		});

		beforeEach(async () => {
			ownerId = await createUser(`owner-${id()}@acme.example`, true);
			organizationId = await createOrganization(ownerId);
			email = `person-${id()}@elsewhere.example`;
			personId = await createUser(email);
		});

		afterAll(async () => {
			await pool?.end();
		});

		it("keeps the membership when a second invite is still around", async () => {
			const first = await invite(organizationId, ownerId, email);
			const second = await invite(organizationId, ownerId, email.toUpperCase());

			expect(await answer(accept, personId, first)).toBe(200);
			const spaceId = Space.SpaceId.make(id());
			await database().insert(Db.spaces).values({
				id: spaceId,
				name: "Space",
				organizationId,
				createdById: ownerId,
			});
			await database()
				.insert(Db.spaceMembers)
				.values({ id: id(), spaceId, userId: personId, role: "member" });

			expect(await answer(decline, personId, second)).toBe(404);
			expect(await membershipsOf(personId)).toEqual([
				{ organizationId, hasProSeat: true },
			]);
			expect(
				await database()
					.select({ userId: Db.spaceMembers.userId })
					.from(Db.spaceMembers)
					.where(eq(Db.spaceMembers.spaceId, spaceId)),
			).toEqual([{ userId: personId }]);
		});

		it("lets one of two open invites through when both are accepted at once", async () => {
			const first = await invite(organizationId, ownerId, email);
			const second = await invite(organizationId, ownerId, email);

			const answers = await Promise.all([
				answer(accept, personId, first),
				answer(accept, personId, second),
			]);

			expect(answers.sort()).toEqual([200, 404]);
			expect(await membershipsOf(personId)).toHaveLength(1);
		});

		it("answers when one invite is accepted and another declined at once", async () => {
			for (let round = 0; round < 10; round++) {
				const roundEmail = `round-${id()}@elsewhere.example`;
				const roundPersonId = await createUser(roundEmail);
				const first = await invite(organizationId, ownerId, roundEmail);
				const second = await invite(organizationId, ownerId, roundEmail);

				const [accepted, declined] = await Promise.all([
					answer(accept, roundPersonId, first),
					answer(decline, roundPersonId, second),
				]);

				// Declining works when it comes first. Otherwise the invite is gone.
				expect(accepted).toBe(200);
				expect([200, 404]).toContain(declined);
				expect(await membershipsOf(roundPersonId)).toHaveLength(1);
				expect(await inviteExists(second)).toBe(false);
			}
		});

		it("leaves other invites alone", async () => {
			const otherOrganizationId = await createOrganization(ownerId);
			const accepted = await invite(organizationId, ownerId, email);
			const elsewhere = await invite(otherOrganizationId, ownerId, email);
			const somebodyElse = await invite(
				organizationId,
				ownerId,
				`other-${email}`,
			);
			const similarAddress = await invite(
				organizationId,
				ownerId,
				email.replace("person", "p\u00e9rson"),
			);
			const answeredBefore = await invite(
				organizationId,
				ownerId,
				email,
				"accepted",
			);

			expect(await answer(accept, personId, somebodyElse)).toBe(403);
			expect(await inviteExists(accepted)).toBe(true);
			expect(await answer(accept, personId, accepted.toUpperCase())).toBe(200);

			expect(await inviteExists(accepted)).toBe(false);
			expect(await inviteExists(elsewhere)).toBe(true);
			expect(await inviteExists(somebodyElse)).toBe(true);
			expect(await inviteExists(similarAddress)).toBe(true);
			expect(await inviteExists(answeredBefore)).toBe(true);
		});

		it("still lets somebody who was added directly leave by declining", async () => {
			const inviteId = await invite(organizationId, ownerId, email);
			await addMember(organizationId, personId, "member");

			expect(await answer(decline, personId, inviteId)).toBe(200);
			expect(await membershipsOf(personId)).toEqual([]);
		});

		it("keeps a member who joined through SSO when they decline the old invite", async () => {
			const inviteId = await invite(organizationId, ownerId, email, "accepted");
			await addMember(organizationId, personId, "member");

			expect(await answer(decline, personId, inviteId)).toBe(404);
			expect(await membershipsOf(personId)).toEqual([
				{ organizationId, hasProSeat: false },
			]);
		});

		it("opens a pending invite and sends a member of an answered one to the dashboard", async () => {
			await database()
				.update(Db.users)
				.set({ name: "Owner" })
				.where(eq(Db.users.id, ownerId));
			const pending = await invite(organizationId, ownerId, email);
			const accepted = await invite(organizationId, ownerId, email, "accepted");
			const open = (userId: User.UserId, inviteId: string) => {
				fixture.userId = userId;
				return InvitePage({ params: Promise.resolve({ inviteId }) });
			};

			await expect(open(personId, pending)).resolves.toBeTruthy();
			await expect(open(personId, accepted)).rejects.toThrow("NOT_FOUND");
			await addMember(organizationId, personId, "member");
			await expect(open(personId, accepted)).rejects.toThrow(
				"REDIRECT /dashboard",
			);
		});
	},
);
