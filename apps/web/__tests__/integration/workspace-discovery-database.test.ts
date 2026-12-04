import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import { Organisation, User } from "@cap/web-domain";
import { and, eq } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { createPool, type Pool } from "mysql2/promise";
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
	currentUserId: null as string | null,
	rateLimited: false,
	sent: [] as { email: string; subject: string }[],
	env: {
		CAP_WORKSPACE_DISCOVERY: true,
		CAP_WORKSPACE_DISCOVERY_EMAILS: true,
		CAP_TEAM_PATH_CARD: true,
		CAP_TEAM_PATH_EXCLUDED_DOMAINS: undefined as string | undefined,
		WEB_URL: "https://cap.example",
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
vi.mock("@cap/database/auth/session", async () => {
	const Db = await import("@cap/database/schema");
	const { eq } = await import("drizzle-orm");
	return {
		getCurrentUser: async () => {
			if (!fixture.currentUserId) return null;
			const [user] = await (fixture.database as MySql2Database)
				.select()
				.from(Db.users)
				.where(eq(Db.users.id, fixture.currentUserId as never));
			return user ?? null;
		},
	};
});
vi.mock("@cap/database/auth/disposable-email", () => ({
	isDisposableEmailDomain: async () => false,
}));
vi.mock("@cap/database/auth/sso", () => ({
	getRegisteredSsoOrganization: async () => {
		throw new Error("No SSO");
	},
	getWorkOS: () => ({}),
	normalizeSsoDomain: (value: string) => value,
}));
vi.mock("@cap/database/emails/config", () => ({
	sendEmail: async (input: { email: string; subject: string }) => {
		fixture.sent.push({ email: input.email, subject: input.subject });
		return {};
	},
}));
vi.mock("@/lib/rate-limit", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/rate-limit")>()),
	isRateLimited: async () => fixture.rateLimited,
}));
vi.mock("@/lib/server-analytics", () => ({ trackServerEvent: () => {} }));
vi.mock("@/lib/server", () => ({ runPromise: async () => null }));
vi.mock("next/cache", () => ({ revalidatePath: () => {} }));

const { findDiscoverableWorkspaces } = await import(
	"@/lib/workspace-discovery"
);
const {
	decideJoinRequest,
	getWorkspaceDiscovery,
	requestToJoinWorkspace,
	updateWorkspaceDiscovery,
} = await import("@/actions/organization/workspace-discovery");

const databaseUrl = process.env.CAP_INFRA_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;

const createUser = async (
	email: string,
	options: { verified?: boolean } = {},
) => {
	const userId = User.UserId.make(id());
	await database()
		.insert(Db.users)
		.values({
			id: userId,
			email,
			name: email.split("@")[0],
			emailVerified: options.verified === false ? null : new Date(),
			activeOrganizationId: Organisation.OrganisationId.make(""),
		});
	return userId;
};

const createWorkspace = async (ownerId: User.UserId, name = "Acme") => {
	const organizationId = Organisation.OrganisationId.make(id());
	await database().insert(Db.organizations).values({
		id: organizationId,
		name,
		ownerId,
	});
	await database().insert(Db.organizationMembers).values({
		id: id(),
		organizationId,
		userId: ownerId,
		role: "owner",
	});
	return organizationId;
};

const loadUser = async (userId: User.UserId) => {
	const [user] = await database()
		.select()
		.from(Db.users)
		.where(eq(Db.users.id, userId));
	if (!user) throw new Error("Missing user");
	return user;
};

const membership = async (
	organizationId: Organisation.OrganisationId,
	userId: User.UserId,
) =>
	database()
		.select({
			role: Db.organizationMembers.role,
			hasProSeat: Db.organizationMembers.hasProSeat,
		})
		.from(Db.organizationMembers)
		.where(
			and(
				eq(Db.organizationMembers.organizationId, organizationId),
				eq(Db.organizationMembers.userId, userId),
			),
		);

const joinRequests = async (organizationId: Organisation.OrganisationId) =>
	database()
		.select()
		.from(Db.organizationJoinRequests)
		.where(eq(Db.organizationJoinRequests.organizationId, organizationId));

const as = (userId: User.UserId | null) => {
	fixture.currentUserId = userId;
};

const discoverableCompany = async (options: { autoApprove?: boolean } = {}) => {
	const domain = `acme-${id()}.example`;
	const admin = await createUser(`admin@${domain}`);
	const organizationId = await createWorkspace(admin);
	as(admin);
	expect(
		await updateWorkspaceDiscovery({
			organizationId,
			domain,
			autoApprove: options.autoApprove ?? false,
		}),
	).toEqual({ ok: true });
	return { domain, admin, organizationId };
};

describe.runIf(Boolean(databaseUrl))(
	"workspace discovery against a real database",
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

		beforeEach(() => {
			fixture.rateLimited = false;
			fixture.sent = [];
			fixture.currentUserId = null;
		});

		afterAll(async () => {
			await pool?.end();
		});

		it("only lets an admin enable a domain they hold a verified email on", async () => {
			const domain = `acme-${id()}.example`;
			const admin = await createUser(`admin@${domain}`);
			const organizationId = await createWorkspace(admin);
			as(admin);
			expect(
				await updateWorkspaceDiscovery({
					organizationId,
					domain: `other-${id()}.example`,
					autoApprove: false,
				}),
			).toEqual({ ok: false, reason: "domain" });
			const settings = await getWorkspaceDiscovery(organizationId);
			expect(settings).toMatchObject({
				available: true,
				domain: null,
				domainOptions: [domain],
			});

			const personal = await createUser(`owner-${id()}@gmail.com`);
			const personalWorkspace = await createWorkspace(personal);
			as(personal);
			expect(await getWorkspaceDiscovery(personalWorkspace)).toMatchObject({
				domainOptions: [],
			});
			expect(
				await updateWorkspaceDiscovery({
					organizationId: personalWorkspace,
					domain: "gmail.com",
					autoApprove: false,
				}),
			).toEqual({ ok: false, reason: "domain" });

			const unverified = await createUser(`late@${domain}`, {
				verified: false,
			});
			const unverifiedWorkspace = await createWorkspace(unverified);
			as(unverified);
			expect(await getWorkspaceDiscovery(unverifiedWorkspace)).toMatchObject({
				domainOptions: [],
			});
		});

		it("refuses settings changes from members and other workspaces", async () => {
			const { domain, organizationId } = await discoverableCompany();
			const member = await createUser(`member@${domain}`);
			await database().insert(Db.organizationMembers).values({
				id: id(),
				organizationId,
				userId: member,
				role: "member",
			});
			as(member);
			await expect(
				updateWorkspaceDiscovery({
					organizationId,
					domain: null,
					autoApprove: false,
				}),
			).rejects.toThrow();
			await expect(getWorkspaceDiscovery(organizationId)).rejects.toThrow();

			const outsider = await createUser(`outsider@${domain}`);
			as(outsider);
			await expect(
				updateWorkspaceDiscovery({
					organizationId,
					domain: null,
					autoApprove: false,
				}),
			).rejects.toThrow();
		});

		it("shows the workspace only to verified people on the exact domain", async () => {
			const { domain, organizationId } = await discoverableCompany();
			const colleague = await loadUser(await createUser(`sam@${domain}`));
			expect(await findDiscoverableWorkspaces(colleague)).toEqual([
				{
					id: organizationId,
					name: "Acme",
					iconUrl: null,
					domain,
					requested: false,
				},
			]);

			for (const email of [
				`someone-${id()}@gmail.com`,
				`sam@eu.${domain}`,
				`sam@${domain}.example`,
			]) {
				expect(
					await findDiscoverableWorkspaces(
						await loadUser(await createUser(email)),
					),
				).toEqual([]);
			}
			const unverified = await createUser(`pat@${domain}`, { verified: false });
			expect(
				await findDiscoverableWorkspaces(await loadUser(unverified)),
			).toEqual([]);

			fixture.env.CAP_WORKSPACE_DISCOVERY = false;
			try {
				expect(await findDiscoverableWorkspaces(colleague)).toEqual([]);
			} finally {
				fixture.env.CAP_WORKSPACE_DISCOVERY = true;
			}
		});

		it("records one pending request, emails admins once and lets an admin approve without a seat", async () => {
			const { domain, admin, organizationId } = await discoverableCompany();
			const colleague = await createUser(`kim@${domain}`);
			as(colleague);
			expect(await requestToJoinWorkspace(organizationId)).toEqual({
				ok: true,
				status: "pending",
			});
			expect(await requestToJoinWorkspace(organizationId)).toEqual({
				ok: true,
				status: "pending",
			});
			expect(await joinRequests(organizationId)).toHaveLength(1);
			expect(fixture.sent).toEqual([
				{
					email: `admin@${domain}`,
					subject: `kim asked to join Acme on Cap`,
				},
			]);
			expect(
				(await findDiscoverableWorkspaces(await loadUser(colleague)))[0]
					?.requested,
			).toBe(true);

			const [request] = await joinRequests(organizationId);
			if (!request) throw new Error("Missing request");

			await expect(
				decideJoinRequest({ requestId: request.id, decision: "approve" }),
			).rejects.toThrow();

			as(admin);
			expect(
				await decideJoinRequest({ requestId: request.id, decision: "approve" }),
			).toEqual({ ok: true, status: "approved" });
			expect(
				await decideJoinRequest({ requestId: request.id, decision: "decline" }),
			).toEqual({ ok: true, status: "approved" });
			expect(await membership(organizationId, colleague)).toEqual([
				{ role: "member", hasProSeat: false },
			]);
			const [decided] = await joinRequests(organizationId);
			expect(decided?.decidedByUserId).toBe(admin);
			expect(decided?.decidedAt).not.toBeNull();
			expect(
				await findDiscoverableWorkspaces(await loadUser(colleague)),
			).toEqual([]);
		});

		it("does not let admins of another workspace decide", async () => {
			const { domain, organizationId } = await discoverableCompany();
			const colleague = await createUser(`lee@${domain}`);
			as(colleague);
			await requestToJoinWorkspace(organizationId);
			const [request] = await joinRequests(organizationId);
			if (!request) throw new Error("Missing request");

			const other = await discoverableCompany();
			as(other.admin);
			await expect(
				decideJoinRequest({ requestId: request.id, decision: "approve" }),
			).rejects.toThrow();
			expect(await membership(organizationId, colleague)).toEqual([]);
		});

		it("hides the workspace after a decline and refuses another request", async () => {
			const { domain, admin, organizationId } = await discoverableCompany();
			const colleague = await createUser(`ash@${domain}`);
			as(colleague);
			await requestToJoinWorkspace(organizationId);
			const [request] = await joinRequests(organizationId);
			if (!request) throw new Error("Missing request");
			as(admin);
			expect(
				await decideJoinRequest({ requestId: request.id, decision: "decline" }),
			).toEqual({ ok: true, status: "declined" });
			as(colleague);
			expect(
				await findDiscoverableWorkspaces(await loadUser(colleague)),
			).toEqual([]);
			expect(await requestToJoinWorkspace(organizationId)).toEqual({
				ok: false,
				reason: "unavailable",
			});
			expect(await membership(organizationId, colleague)).toEqual([]);
		});

		it("joins straight away without a seat when auto-approve is on", async () => {
			const { domain, organizationId } = await discoverableCompany({
				autoApprove: true,
			});
			const colleague = await createUser(`jo@${domain}`);
			as(colleague);
			expect(await requestToJoinWorkspace(organizationId)).toEqual({
				ok: true,
				status: "joined",
			});
			expect(await membership(organizationId, colleague)).toEqual([
				{ role: "member", hasProSeat: false },
			]);
			expect((await loadUser(colleague)).activeOrganizationId).toBe(
				organizationId,
			);
			expect(fixture.sent).toEqual([]);
		});

		it("keeps removed members out even with auto-approve on", async () => {
			const { domain, organizationId } = await discoverableCompany({
				autoApprove: true,
			});
			const colleague = await createUser(`ren@${domain}`);
			as(colleague);
			expect(await requestToJoinWorkspace(organizationId)).toEqual({
				ok: true,
				status: "joined",
			});
			await database()
				.delete(Db.organizationMembers)
				.where(
					and(
						eq(Db.organizationMembers.organizationId, organizationId),
						eq(Db.organizationMembers.userId, colleague),
					),
				);
			expect(
				await findDiscoverableWorkspaces(await loadUser(colleague)),
			).toEqual([]);
			expect(await requestToJoinWorkspace(organizationId)).toEqual({
				ok: false,
				reason: "unavailable",
			});
			expect(await membership(organizationId, colleague)).toEqual([]);
		});

		it("still lists open workspaces when earlier requests fill the first rows", async () => {
			const domain = `acme-${id()}.example`;
			const colleague = await createUser(`lou@${domain}`);
			for (let index = 0; index < 6; index++) {
				const admin = await createUser(`admin${index}@${domain}`);
				const organizationId = await createWorkspace(admin, `Team ${index}`);
				as(admin);
				await updateWorkspaceDiscovery({
					organizationId,
					domain,
					autoApprove: false,
				});
				await database().insert(Db.organizationJoinRequests).values({
					id: id(),
					organizationId,
					userId: colleague,
					status: "declined",
				});
			}
			const lastAdmin = await createUser(`admin-open@${domain}`);
			const open = await createWorkspace(lastAdmin, "Open Team");
			as(lastAdmin);
			await updateWorkspaceDiscovery({
				organizationId: open,
				domain,
				autoApprove: false,
			});
			const visible = await findDiscoverableWorkspaces(
				await loadUser(colleague),
			);
			expect(visible.map((workspace) => workspace.id)).toEqual([open]);
		});

		it("revokes pending requests when discovery is turned off or the domain changes", async () => {
			const { domain, admin, organizationId } = await discoverableCompany();
			const colleague = await createUser(`max@${domain}`);
			as(colleague);
			await requestToJoinWorkspace(organizationId);

			as(admin);
			expect(
				await updateWorkspaceDiscovery({
					organizationId,
					domain: null,
					autoApprove: true,
				}),
			).toEqual({ ok: true });
			const [request] = await joinRequests(organizationId);
			expect(request?.status).toBe("revoked");
			expect(
				await findDiscoverableWorkspaces(await loadUser(colleague)),
			).toEqual([]);
			as(colleague);
			expect(await requestToJoinWorkspace(organizationId)).toEqual({
				ok: false,
				reason: "unavailable",
			});
			if (!request) throw new Error("Missing request");
			as(admin);
			expect(
				await decideJoinRequest({ requestId: request.id, decision: "approve" }),
			).toEqual({ ok: true, status: "revoked" });
			expect(await membership(organizationId, colleague)).toEqual([]);
			const [organization] = await database()
				.select({
					domain: Db.organizations.discoveryDomain,
					autoApprove: Db.organizations.discoveryAutoApprove,
					enabledBy: Db.organizations.discoveryEnabledByUserId,
				})
				.from(Db.organizations)
				.where(eq(Db.organizations.id, organizationId));
			expect(organization).toEqual({
				domain: null,
				autoApprove: false,
				enabledBy: null,
			});
		});

		it("revokes an approval when the requester no longer holds a verified email there", async () => {
			const { domain, admin, organizationId } = await discoverableCompany();
			const colleague = await createUser(`rae@${domain}`);
			as(colleague);
			await requestToJoinWorkspace(organizationId);
			await database()
				.update(Db.users)
				.set({ email: `rae-${id()}@gmail.com`, emailVerified: null })
				.where(eq(Db.users.id, colleague));
			const [request] = await joinRequests(organizationId);
			if (!request) throw new Error("Missing request");
			as(admin);
			expect(
				await decideJoinRequest({ requestId: request.id, decision: "approve" }),
			).toEqual({ ok: true, status: "revoked" });
			expect(await membership(organizationId, colleague)).toEqual([]);
		});

		it("rate limits requests and refuses workspaces on another domain", async () => {
			const { organizationId } = await discoverableCompany();
			const elsewhere = await createUser(`zed@other-${id()}.example`);
			as(elsewhere);
			expect(await requestToJoinWorkspace(organizationId)).toEqual({
				ok: false,
				reason: "unavailable",
			});

			const { domain, organizationId: busy } = await discoverableCompany();
			const colleague = await createUser(`rio@${domain}`);
			as(colleague);
			fixture.rateLimited = true;
			expect(await requestToJoinWorkspace(busy)).toEqual({
				ok: false,
				reason: "rate_limited",
			});
			expect(await joinRequests(busy)).toEqual([]);
		});
	},
);
