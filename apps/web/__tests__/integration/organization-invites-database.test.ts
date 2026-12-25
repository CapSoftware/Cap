import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import { Organisation, User } from "@cap/web-domain";
import { eq, sql } from "drizzle-orm";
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
	user: undefined as { id: string; email: string } | undefined,
	emails: [] as string[],
	askLimit: async () => {},
	writing: 0,
	bothWriting: Promise.withResolvers<void>(),
	met: false,
}));

vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: () => meetBeforeWriting(fixture.database as MySql2Database),
}));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => fixture.user,
}));
vi.mock("@cap/database/emails/config", () => ({
	sendEmail: async ({ email }: { email: string }) => {
		fixture.emails.push(email);
		return { data: { id: "sent" }, error: null };
	},
}));
vi.mock("@cap/env", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/env")>()),
	serverEnv: () => ({ WEB_URL: "https://cap.example" }),
}));
vi.mock("@/lib/rate-limit", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/rate-limit")>()),
	isRateLimited: async () => {
		await fixture.askLimit();
		return false;
	},
}));

const { sendOrganizationInvites } = await import(
	"@/actions/organization/send-invites"
);

type Transaction = Parameters<Parameters<MySql2Database["transaction"]>[0]>[0];

// Two calls that are not held apart meet here, after reading the existing
// invites and before writing the new ones.
const meet = async () => {
	if (++fixture.writing === 2) fixture.bothWriting.resolve();
	await Promise.race([
		fixture.bothWriting.promise.then(() => {
			fixture.met = true;
		}),
		new Promise((resolve) => setTimeout(resolve, 500)),
	]);
};

const override = <T extends object>(target: T, methods: Partial<T>) =>
	new Proxy(target, {
		get: (object, key) =>
			Reflect.get(key in methods ? methods : object, key) as unknown,
	});

function meetBeforeWriting(database: MySql2Database) {
	return override(database, {
		transaction: (run) =>
			database.transaction((tx: Transaction) =>
				run(
					override(tx, {
						insert: ((table: typeof Db.organizationInvites) => ({
							values: async (
								rows: (typeof Db.organizationInvites.$inferInsert)[],
							) => {
								await meet();
								await tx.insert(table).values(rows);
							},
						})) as unknown as Transaction["insert"],
					}),
				),
			),
	});
}

const databaseUrl = process.env.CAP_INFRA_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;

const createOrganization = async (ownerId: User.UserId) => {
	const organizationId = Organisation.OrganisationId.make(id());
	await database()
		.insert(Db.organizations)
		.values({ id: organizationId, name: "Team", ownerId });
	await database()
		.insert(Db.organizationMembers)
		.values({ id: id(), organizationId, userId: ownerId, role: "owner" });
	return organizationId;
};

const invitesOf = (organizationId: Organisation.OrganisationId) =>
	database()
		.select({ email: Db.organizationInvites.invitedEmail })
		.from(Db.organizationInvites)
		.where(eq(Db.organizationInvites.organizationId, organizationId));

describe.runIf(Boolean(databaseUrl))(
	"organization invites against a real database",
	() => {
		let pool: Pool;
		let ownerId: User.UserId;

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

		beforeEach(async () => {
			fixture.emails = [];
			fixture.askLimit = async () => {};
			fixture.writing = 0;
			fixture.bothWriting = Promise.withResolvers<void>();
			fixture.met = false;
			ownerId = User.UserId.make(id());
			const email = `owner-${ownerId}@acme.example`;
			await database()
				.insert(Db.users)
				.values({
					id: ownerId,
					email,
					activeOrganizationId: Organisation.OrganisationId.make(""),
				});
			fixture.user = { id: ownerId, email };
		});

		afterAll(async () => {
			await pool?.end();
		});

		it("sends one invite when two are sent at once", async () => {
			const organizationId = await createOrganization(ownerId);
			const email = `new-${id()}@elsewhere.example`;

			await Promise.all([
				sendOrganizationInvites([email], organizationId),
				sendOrganizationInvites([email], organizationId),
			]);

			expect(await invitesOf(organizationId)).toEqual([{ email }]);
			expect(fixture.emails).toEqual([email]);
		});

		it("leaves the organization free while it asks for the limit", async () => {
			const organizationId = await createOrganization(ownerId);
			const email = `new-${id()}@elsewhere.example`;
			let lock: Promise<unknown> | undefined;
			fixture.askLimit = async () => {
				lock ??= database().execute(
					sql`SELECT id FROM organizations WHERE id = ${organizationId} FOR UPDATE NOWAIT`,
				);
				await lock;
			};

			await sendOrganizationInvites([email], organizationId);

			expect(await invitesOf(organizationId)).toEqual([{ email }]);
		});

		it("does not make two organizations wait for each other", async () => {
			const first = await createOrganization(ownerId);
			const second = await createOrganization(ownerId);
			const email = `new-${id()}@elsewhere.example`;

			await Promise.all([
				sendOrganizationInvites([email], first),
				sendOrganizationInvites([email], second),
			]);

			expect(fixture.met).toBe(true);
			expect(await invitesOf(first)).toEqual([{ email }]);
			expect(await invitesOf(second)).toEqual([{ email }]);
		});
	},
);
