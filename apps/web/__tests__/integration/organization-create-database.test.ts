import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import { Organisation, User } from "@cap/web-domain";
import { and, eq } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { createPool, type Pool } from "mysql2/promise";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

const fixture = vi.hoisted(() => ({
	database: undefined as unknown,
	userId: undefined as string | undefined,
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: () => {
		if (!fixture.database) throw new Error("Test database is not connected.");
		return fixture.database;
	},
}));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () =>
		fixture.userId ? { id: fixture.userId } : undefined,
}));
vi.mock("@cap/web-backend", () => ({ S3Buckets: {} }));
vi.mock("@/lib/server", () => ({ runPromise: vi.fn() }));
vi.mock("@/lib/rate-limit", () => ({
	RATE_LIMIT_IDS: {},
	isRateLimited: async () => false,
}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));

const { createOrganization } = await import("@/components/forms/server");
const { ORGANIZATION_NAME_TAKEN_MESSAGE } = await import(
	"@/lib/workspace-creation-limits"
);

const databaseUrl = process.env.CAP_INFRA_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;

const createUser = async () => {
	const userId = User.UserId.make(id());
	await database()
		.insert(Db.users)
		.values({
			id: userId,
			email: `${userId}@example.com`,
			activeOrganizationId: Organisation.OrganisationId.make(id()),
		});
	return userId;
};

const insertOrganization = async (
	ownerId: User.UserId,
	name: string,
	options?: { tombstoned?: boolean },
) => {
	const orgId = Organisation.OrganisationId.make(id());
	await database()
		.insert(Db.organizations)
		.values({
			id: orgId,
			name,
			ownerId,
			tombstoneAt: options?.tombstoned ? new Date() : null,
		});
	return orgId;
};

const create = (userId: User.UserId, name: string) => {
	fixture.userId = userId;
	const data = new FormData();
	data.append("name", name);
	return createOrganization(data);
};

const liveOrganizationsNamed = (ownerId: User.UserId, name: string) =>
	database()
		.select({ id: Db.organizations.id })
		.from(Db.organizations)
		.where(
			and(
				eq(Db.organizations.ownerId, ownerId),
				eq(Db.organizations.name, name),
			),
		);

describe.runIf(Boolean(databaseUrl))(
	"organization creation against a real database",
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

		it("creates an organization whose name another account already uses", async () => {
			const name = `Demo ${id()}`;
			await insertOrganization(await createUser(), name);
			const userId = await createUser();

			const result = await create(userId, name);

			expect(result).toMatchObject({ success: true });
			if (!result.success) return;
			const [user] = await database()
				.select({ activeOrganizationId: Db.users.activeOrganizationId })
				.from(Db.users)
				.where(eq(Db.users.id, userId));
			expect(user?.activeOrganizationId).toBe(result.organizationId);
			const [member] = await database()
				.select({ role: Db.organizationMembers.role })
				.from(Db.organizationMembers)
				.where(
					and(
						eq(Db.organizationMembers.organizationId, result.organizationId),
						eq(Db.organizationMembers.userId, userId),
					),
				);
			expect(member?.role).toBe("owner");
		});

		it("refuses a name the person already owns, in any letter case", async () => {
			const name = `Demo ${id()}`;
			const userId = await createUser();
			await insertOrganization(userId, name);

			const result = await create(userId, name.toUpperCase());

			expect(result).toEqual({
				success: false,
				error: ORGANIZATION_NAME_TAKEN_MESSAGE,
			});
			expect(await liveOrganizationsNamed(userId, name)).toHaveLength(1);
		});

		it("reuses the name of an organization the person deleted", async () => {
			const name = `Demo ${id()}`;
			const userId = await createUser();
			await insertOrganization(userId, name, { tombstoned: true });

			const result = await create(userId, name);

			expect(result).toMatchObject({ success: true });
			expect(await liveOrganizationsNamed(userId, name)).toHaveLength(2);
		});
	},
);
