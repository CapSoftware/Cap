import * as Db from "@cap/database/schema";
import type { DbClient } from "@cap/web-backend";
import type { MySqlTable } from "drizzle-orm/mysql-core";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ db: vi.fn() }));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: mocks.db,
}));

const userId = "user_one";
const createdAt = new Date("2025-10-23T11:30:29Z");

// Older space memberships store the role capitalised.
const space = {
	id: "spc_one",
	name: "Team",
	description: null,
	organizationId: "org_one",
	createdById: "user_other",
	primary: false,
	privacy: "Private",
	public: false,
	hasPassword: false,
	icon: null,
	settings: null,
	role: "Admin",
	memberCount: 2,
	capCount: 1,
	folderCount: 0,
	createdAt,
	updatedAt: createdAt,
};

const client = {
	select: (fields?: Record<string, unknown>) => {
		let table: MySqlTable;
		const rows = () => {
			if (table === Db.agentApiKeys)
				return [
					{
						id: userId,
						email: "test@example.com",
						activeOrganizationId: "org_one",
						tokenId: "token_one",
						scopes: ["caps:read", "library:read"],
						expiresAt: new Date(Date.now() + 60_000),
						revokedAt: null,
						lastUsedAt: new Date(),
					},
				];
			if (table === Db.organizationMembers)
				return [{ id: "member_one", role: "member", hasProSeat: true }];
			if (table === Db.spaces)
				return fields && "memberRole" in fields
					? [
							{
								organizationId: "org_one",
								createdById: "user_other",
								privacy: "Private",
								memberRole: "Admin",
								organizationRole: "member",
							},
						]
					: [space];
			if (table === Db.spaceMembers)
				return [
					{
						id: "spm_one",
						userId,
						email: "test@example.com",
						name: null,
						role: "Admin",
						createdAt,
						updatedAt: createdAt,
					},
					{
						id: "spm_two",
						userId: "user_two",
						email: "two@example.com",
						name: "Two",
						role: "member",
						createdAt,
						updatedAt: createdAt,
					},
				];
			return [];
		};
		const query = {
			from: (value: MySqlTable) => {
				table = value;
				return query;
			},
			innerJoin: () => query,
			leftJoin: () => query,
			where: () => query,
			limit: () =>
				Object.assign(Promise.resolve(rows()), { for: async () => rows() }),
			orderBy: async () => rows(),
		};
		return query;
	},
	update: () => ({ set: () => ({ where: async () => [{ affectedRows: 1 }] }) }),
	transaction: <T>(callback: (tx: DbClient) => Promise<T>) =>
		callback(client as unknown as DbClient),
};

describe("agent space reads with capitalised member roles", () => {
	let GET: typeof import("@/app/api/v1/[...route]/route").GET;

	beforeAll(async () => {
		Object.assign(process.env, {
			NEXT_PUBLIC_WEB_URL: "http://localhost",
			WEB_URL: "http://localhost",
			DATABASE_URL: "mysql://unused:unused@127.0.0.1:3306/unused",
			NEXTAUTH_SECRET: "synthetic-test-secret-that-is-long-enough",
			NEXTAUTH_URL: "http://localhost",
			CAP_AWS_BUCKET: "cap-default",
			CAP_AWS_REGION: "us-east-1",
			CAP_AWS_ACCESS_KEY: "synthetic",
			CAP_AWS_SECRET_KEY: "synthetic",
			NODE_ENV: "test",
		});
		({ GET } = await import("@/app/api/v1/[...route]/route"));
	});

	beforeEach(() => {
		mocks.db.mockReturnValue(client);
	});

	const get = (path: string) =>
		GET(
			new Request(`http://localhost/api/v1${path}`, {
				headers: { Authorization: `Bearer cap_cli_${"a".repeat(43)}` },
			}),
		);

	it("lists spaces", async () => {
		const response = await get("/organizations/org_one/spaces");
		expect(response.status).toBe(200);
		const body = (await response.json()) as {
			spaces: { id: string; role: string; capabilities: unknown }[];
		};
		expect(body.spaces).toHaveLength(1);
		expect(body.spaces[0]).toMatchObject({ id: "spc_one", role: "admin" });
	});

	it("lists space members and treats a capitalised admin as an admin", async () => {
		const response = await get("/spaces/spc_one/members");
		expect(response.status).toBe(200);
		const body = (await response.json()) as {
			members: {
				id: string;
				role: string;
				capabilities: { update: { reason: string | null } };
			}[];
		};
		expect(body.members.map((member) => member.role)).toEqual([
			"admin",
			"member",
		]);
		expect(body.members[0]?.capabilities.update.reason).toBe("SCOPE_REQUIRED");
	});
});
