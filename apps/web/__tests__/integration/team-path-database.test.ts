import { randomUUID } from "node:crypto";
import { PERSONAL_ORGANIZATION_NAME } from "@cap/database/organization-pointer";
import * as Db from "@cap/database/schema";
import { Organisation, User } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { createPool, type Pool } from "mysql2/promise";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

const fixture = vi.hoisted(() => ({
	database: undefined as unknown,
	disposable: new Set<string>(),
	env: {
		CAP_TEAM_PATH_CARD: true,
		CAP_TEAM_PATH_EXCLUDED_DOMAINS: undefined as string | undefined,
	},
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: () => {
		if (!fixture.database) throw new Error("Test database is not connected.");
		return fixture.database;
	},
}));
vi.mock("@cap/env", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/env")>()),
	serverEnv: () => fixture.env,
}));
vi.mock("@cap/utils", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/utils")>()),
	userIsPro: (user?: { stripeSubscriptionStatus?: string | null } | null) =>
		user?.stripeSubscriptionStatus === "active",
}));
vi.mock("@cap/database/auth/disposable-email", () => ({
	isDisposableEmailDomain: async (domain: string) =>
		fixture.disposable.has(domain),
}));

const { findTeamPathTarget, TEAM_PATH_SNOOZE_MS } = await import(
	"@/lib/team-path"
);
const { storedEmailDomain } = await import("@/lib/public-email-domains");

const databaseUrl = process.env.CAP_INFRA_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;

const createUser = async (
	email: string,
	options: { verified?: boolean; subscription?: string } = {},
) => {
	const userId = User.UserId.make(id());
	await database()
		.insert(Db.users)
		.values({
			id: userId,
			email,
			emailVerified: options.verified === false ? null : new Date(),
			stripeSubscriptionStatus: options.subscription ?? null,
			activeOrganizationId: Organisation.OrganisationId.make(""),
		});
	return userId;
};

const createOrganization = async (
	ownerId: User.UserId,
	name = PERSONAL_ORGANIZATION_NAME,
) => {
	const organizationId = Organisation.OrganisationId.make(id());
	await database().insert(Db.organizations).values({
		id: organizationId,
		name,
		ownerId,
	});
	await addMember(organizationId, ownerId, "owner");
	await database()
		.update(Db.users)
		.set({ activeOrganizationId: organizationId })
		.where(eq(Db.users.id, ownerId));
	return organizationId;
};

const addMember = async (
	organizationId: Organisation.OrganisationId,
	userId: User.UserId,
	role: "owner" | "admin" | "member" = "member",
	hasProSeat = false,
) => {
	await database().insert(Db.organizationMembers).values({
		id: id(),
		organizationId,
		userId,
		role,
		hasProSeat,
	});
};

const loadUser = async (userId: User.UserId) => {
	const [user] = await database()
		.select()
		.from(Db.users)
		.where(eq(Db.users.id, userId));
	if (!user) throw new Error("Missing user");
	return user;
};

const company = async (others: number) => {
	const domain = `team-${id()}.example`;
	const viewerId = await createUser(`viewer@${domain}`);
	const organizationId = await createOrganization(viewerId);
	for (let index = 0; index < others; index++) {
		await createUser(`person${index}@${domain}`);
	}
	return { domain, viewerId, organizationId };
};

describe.runIf(Boolean(databaseUrl))(
	"team workspace card against a real database",
	() => {
		let pool: Pool;

		beforeAll(async () => {
			if (!databaseUrl) throw new Error("Missing isolated test database URL.");
			const url = new URL(databaseUrl);
			if (
				url.protocol !== "mysql:" ||
				!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
				!/^\/cap_infra_[a-z0-9_]+$/.test(url.pathname)
			)
				throw new Error("These tests require a session-scoped local database.");
			pool = createPool({ uri: databaseUrl, connectionLimit: 4 });
			fixture.database = drizzle(pool);
		});

		afterAll(async () => {
			await pool?.end();
		});

		it("derives the email domain in the database and counts only other verified users", async () => {
			const { domain, viewerId, organizationId } = await company(3);
			await createUser(`unverified@${domain}`, { verified: false });
			await createUser(`someone@sub.${domain}`);

			const viewer = await loadUser(viewerId);
			expect(viewer.emailDomain).toBe(domain);

			const target = await findTeamPathTarget(viewer);
			expect(target).toEqual({
				domain,
				people: "3",
				workspaceName:
					domain.charAt(0).toUpperCase() + domain.split(".")[0]?.slice(1),
				organizationId,
				organizationName: PERSONAL_ORGANIZATION_NAME,
			});
		});

		it("matches mixed-case addresses on the same domain", async () => {
			const { domain, viewerId } = await company(2);
			await createUser(`Mixed.Case@${domain.toUpperCase()}`);
			const target = await findTeamPathTarget(await loadUser(viewerId));
			expect(target?.people).toBe("3");
		});

		it("needs at least three other verified users", async () => {
			const { domain, viewerId } = await company(2);
			await createUser(`unverified@${domain}`, { verified: false });
			expect(await findTeamPathTarget(await loadUser(viewerId))).toBeNull();
		});

		it("skips viewers whose own email is not verified", async () => {
			const { domain } = await company(3);
			const viewerId = await createUser(`late@${domain}`, { verified: false });
			await createOrganization(viewerId);
			expect(await findTeamPathTarget(await loadUser(viewerId))).toBeNull();
		});

		it("skips people already in a workspace with someone else", async () => {
			const { domain, viewerId, organizationId } = await company(3);
			const teammate = await createUser(`mate@${domain}`);
			await addMember(organizationId, teammate);
			expect(await findTeamPathTarget(await loadUser(viewerId))).toBeNull();
		});

		it("skips people who joined another workspace", async () => {
			const { domain, viewerId } = await company(3);
			const otherOwner = await createUser(`owner@${domain}`);
			const otherOrganization = await createOrganization(otherOwner, "Team");
			await addMember(otherOrganization, viewerId);
			expect(await findTeamPathTarget(await loadUser(viewerId))).toBeNull();
		});

		it("skips people with a Pro seat or their own Pro plan", async () => {
			const seated = await company(3);
			const sponsor = await createUser(`sponsor-${id()}@elsewhere.example`);
			const sponsorOrganization = await createOrganization(sponsor, "Agency");
			await database()
				.delete(Db.organizationMembers)
				.where(eq(Db.organizationMembers.organizationId, sponsorOrganization));
			await addMember(sponsorOrganization, seated.viewerId, "member", true);
			expect(
				await findTeamPathTarget(await loadUser(seated.viewerId)),
			).toBeNull();

			const paid = await company(3);
			await database()
				.update(Db.users)
				.set({ stripeSubscriptionStatus: "active" })
				.where(eq(Db.users.id, paid.viewerId));
			expect(
				await findTeamPathTarget(await loadUser(paid.viewerId)),
			).toBeNull();
		});

		it("skips workspaces that already have a pending invite", async () => {
			const { viewerId, organizationId } = await company(3);
			await database()
				.insert(Db.organizationInvites)
				.values({
					id: id(),
					organizationId,
					invitedEmail: `invitee-${id()}@example.com`,
					invitedByUserId: viewerId,
					role: "member",
				});
			expect(await findTeamPathTarget(await loadUser(viewerId))).toBeNull();
		});

		it("respects a dismissal for the snooze window", async () => {
			const { viewerId } = await company(3);
			const now = Date.now();
			await database()
				.update(Db.users)
				.set({
					preferences: {
						notifications: {
							pauseComments: false,
							pauseReplies: false,
							pauseViews: false,
							pauseReactions: false,
						},
						teamPathDismissedAt: new Date(now - 60 * 86_400_000).toISOString(),
					},
				})
				.where(eq(Db.users.id, viewerId));
			const viewer = await loadUser(viewerId);
			expect(await findTeamPathTarget(viewer, now)).toBeNull();
			expect(
				await findTeamPathTarget(viewer, now + TEAM_PATH_SNOOZE_MS),
			).not.toBeNull();
		});

		it("skips disposable domains", async () => {
			const { domain, viewerId } = await company(3);
			fixture.disposable.add(domain);
			expect(await findTeamPathTarget(await loadUser(viewerId))).toBeNull();
		});

		it("shows coarse counts above nine", async () => {
			const nine = await company(9);
			expect(
				(await findTeamPathTarget(await loadUser(nine.viewerId)))?.people,
			).toBe("9");
			const twelve = await company(12);
			expect(
				(await findTeamPathTarget(await loadUser(twelve.viewerId)))?.people,
			).toBe("10+");
		});

		it("skips domains that already have a Pro workspace run by a proven teammate", async () => {
			const { domain, viewerId } = await company(3);
			const admin = await createUser(`admin@${domain}`);
			const owner = await createUser(`owner-${id()}@agency.example`, {
				subscription: "active",
			});
			const workspace = await createOrganization(owner, "Acme Team");
			await addMember(workspace, admin, "admin");
			expect(await findTeamPathTarget(await loadUser(viewerId))).toBeNull();
		});

		it("still shows the card when the domain's workspace has no Pro seat or no proven manager", async () => {
			const freeTeam = await company(3);
			const freeOwner = await createUser(`lead@${freeTeam.domain}`);
			await createOrganization(freeOwner, "Free Team");
			expect(
				await findTeamPathTarget(await loadUser(freeTeam.viewerId)),
			).not.toBeNull();

			const unproven = await company(3);
			const unprovenOwner = await createUser(`lead@${unproven.domain}`, {
				verified: false,
				subscription: "active",
			});
			await createOrganization(unprovenOwner, "Paid Team");
			expect(
				await findTeamPathTarget(await loadUser(unproven.viewerId)),
			).not.toBeNull();
		});

		it("skips domains on the configured exclusion list", async () => {
			const { domain, viewerId } = await company(3);
			fixture.env.CAP_TEAM_PATH_EXCLUDED_DOMAINS = ` other.example, ${domain.toUpperCase()} `;
			try {
				expect(await findTeamPathTarget(await loadUser(viewerId))).toBeNull();
			} finally {
				fixture.env.CAP_TEAM_PATH_EXCLUDED_DOMAINS = undefined;
			}
		});

		it("normalises the domain the same way in the database and in code", async () => {
			const tag = id();
			for (const email of [
				`Alex@ACME-${tag}.Example`,
				` padded-${tag}@pad-${tag}.example `,
				`idn-${tag}@BÜCHER-${tag}.example`,
				`puny-${tag}@xn--bcher-kva-${tag}.example`,
				`two@at-${tag}@last-${tag}.example`,
			]) {
				const userId = await createUser(email);
				const [row] = await database()
					.select({ email: Db.users.email, emailDomain: Db.users.emailDomain })
					.from(Db.users)
					.where(eq(Db.users.id, userId));
				expect(row?.emailDomain).toBe(storedEmailDomain(row?.email ?? ""));
			}
		});
	},
);
