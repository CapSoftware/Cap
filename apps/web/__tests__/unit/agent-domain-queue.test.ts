import * as Db from "@cap/database/schema";
import type { MySqlTable } from "drizzle-orm/mysql-core";
import {
	afterEach,
	beforeAll,
	beforeEach,
	describe,
	expect,
	it,
	vi,
} from "vitest";

const mocks = vi.hoisted(() => ({
	db: vi.fn(),
	start: vi.fn(),
	provider: vi.fn(),
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: mocks.db,
}));
vi.mock("workflow/api", () => ({ start: mocks.start }));
vi.mock("@/lib/rate-limit", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/rate-limit")>()),
	isRateLimited: async () => false,
}));
vi.mock("@/actions/organization/domain-utils", () => ({
	addDomain: mocks.provider,
	getDomainResponse: mocks.provider,
	checkDomainStatus: mocks.provider,
}));

type Row = Record<string, unknown>;
const first = "initial.example.test";
const next = "replacement.example.test";
const proposed = "proposed.example.test";

function makeDatabase() {
	const organization = {
		id: "org_one",
		ownerId: "user_one",
		customDomain: first as string | null,
		metadata: { customDomainRevision: "first", other: "private" } as unknown,
		domainVerified: null as Date | null,
	};
	let idempotency: Row | undefined;
	const operations: Row[] = [];
	const locks: string[] = [];
	let inTransaction = false;
	const client = {
		select: (fields?: Row) => {
			let table: MySqlTable;
			const rows = (locked = false) => {
				if (table === Db.agentApiKeys)
					return [
						{
							id: "user_one",
							email: "owner@example.test",
							activeOrganizationId: "org_one",
							tokenId: "token_one",
							scopes: ["caps:read", "organizations:manage"],
							expiresAt: new Date(Date.now() + 60_000),
							revokedAt: null,
							lastUsedAt: new Date(),
						},
					];
				if (table === Db.agentApiIdempotency)
					return idempotency ? [idempotency] : [];
				if (table === Db.agentApiOperations) {
					if (fields?.ownerId)
						return [
							{
								...organization,
								userId: "user_one",
								memberRole: "owner",
								stripeSubscriptionStatus: "active",
							},
						];
					return operations;
				}
				if (table === Db.organizationMembers)
					return [{ id: "member_one", role: "owner", hasProSeat: false }];
				if (table === Db.users)
					return [
						{
							stripeSubscriptionStatus: "active",
							thirdPartyStripeSubscriptionId: null,
						},
					];
				if (table === Db.organizations) {
					if (fields?.ownerId) {
						if (!locked || !inTransaction)
							throw new Error("Domain read outside locked enqueue");
						locks.push("workspace");
						const row: Row = { ...organization };
						return [
							Object.fromEntries(
								Object.keys(fields).map((key) => [key, row[key]]),
							),
						];
					}
					if (fields?.id && Object.keys(fields).length === 1) return [];
					return [{ ...organization }];
				}
				throw new Error("Unexpected table");
			};
			let locked = false;
			const query = Object.assign(
				Promise.resolve().then(() => rows(locked)),
				{
					from: (value: MySqlTable) => {
						table = value;
						return query;
					},
					where: () => query,
					innerJoin: () => query,
					leftJoin: () => query,
					limit: () => query,
					for: (lock: string) => {
						locked = lock === "update";
						return query;
					},
				},
			);
			return query;
		},
		insert: (table: MySqlTable) => ({
			values: (value: Row) => {
				if (table === Db.agentApiIdempotency)
					idempotency ??= { ...value, state: "pending" };
				else if (table === Db.agentApiOperations) {
					if (!inTransaction || locks.at(-1) !== "workspace")
						throw new Error("Unlocked domain insert");
					locks.push("insert");
					operations.push({
						...value,
						payload: JSON.parse(JSON.stringify(value.payload)),
						state: "queued",
						createdAt: new Date(),
						updatedAt: new Date(),
					});
				} else throw new Error("Unexpected insert");
				return Object.assign(Promise.resolve(), {
					onDuplicateKeyUpdate: async () => {},
				});
			},
		}),
		update: (table: MySqlTable) => ({
			set: (patch: Row) => ({
				where: async () => {
					const row =
						table === Db.agentApiIdempotency
							? idempotency
							: table === Db.agentApiOperations
								? operations[0]
								: table === Db.organizations
									? organization
									: undefined;
					if (!row) throw new Error("Unexpected update");
					Object.assign(row, patch);
					return [{ affectedRows: 1 }];
				},
			}),
		}),
		transaction: async (fn: (tx: unknown) => Promise<unknown>) => {
			inTransaction = true;
			try {
				return await fn(client);
			} finally {
				inTransaction = false;
			}
		},
	};
	return { client, organization, operations, locks };
}

let route: typeof import("@/app/api/v1/[...route]/route");
let worker: typeof import("@/workflows/agent-cap-operation");
let database: ReturnType<typeof makeDatabase>;
beforeAll(async () => {
	Object.assign(process.env, {
		NEXT_PUBLIC_WEB_URL: "http://localhost",
		WEB_URL: "http://localhost",
		DATABASE_URL: "mysql://unused:unused@127.0.0.1:3306/unused",
		NEXTAUTH_SECRET: "synthetic-test-secret-that-is-long-enough",
		NEXTAUTH_URL: "http://localhost",
		CAP_AWS_BUCKET: "synthetic",
		CAP_AWS_REGION: "us-east-1",
		CAP_AWS_ACCESS_KEY: "synthetic",
		CAP_AWS_SECRET_KEY: "synthetic",
		NODE_ENV: "test",
	});
	route = await import("@/app/api/v1/[...route]/route");
	worker = await import("@/workflows/agent-cap-operation");
});
beforeEach(() => {
	database = makeDatabase();
	mocks.db.mockReturnValue(database.client);
	mocks.start.mockResolvedValue({});
	mocks.provider.mockRejectedValue(new Error("Unexpected provider call"));
	vi.stubGlobal("fetch", mocks.provider);
});
afterEach(() => {
	vi.unstubAllGlobals();
});

type Method = "PUT" | "DELETE" | "POST";
function submit(method: Method) {
	const suffix = method === "POST" ? "/verify" : "";
	return route[method](
		new Request(
			`http://localhost/api/v1/organizations/org_one/domain${suffix}`,
			{
				method,
				headers: {
					Authorization: `Bearer cap_cli_${"a".repeat(43)}`,
					"Content-Type": "application/json",
					"X-Cap-Confirmation": "user",
					"Idempotency-Key": "same-domain-operation",
				},
				body:
					method === "PUT" ? JSON.stringify({ domain: proposed }) : undefined,
			},
		),
	);
}

describe.each(["DELETE", "POST", "PUT"] as const)(
	"queued domain %s",
	(method) => {
		it("stores only the locked attachment and replays without rebinding", async () => {
			const response = await submit(method);
			expect(response.status).toBe(200);
			const result = await response.json();
			expect(result).not.toHaveProperty("payload");
			database.organization.customDomain = next;
			database.organization.metadata = { customDomainRevision: "second" };
			const replay = await submit(method);
			expect(replay.status).toBe(200);
			expect(await replay.json()).toMatchObject({ id: result.id });
			expect(database.locks).toEqual(["workspace", "insert"]);
			expect(database.operations).toHaveLength(1);
			expect(database.operations[0]?.payload).toEqual({
				organizationId: "org_one",
				...(method === "PUT" ? { domain: proposed } : {}),
				expectedDomain: { host: first, revision: "first" },
			});
			expect(mocks.start).toHaveBeenCalledTimes(2);
			expect(mocks.provider).not.toHaveBeenCalled();
		});
		it("refuses a replacement between the HTTP request and the first worker read", async () => {
			const response = await submit(method);
			expect(response.status).toBe(200);
			const { id } = await response.json();
			database.organization.customDomain = next;
			database.organization.metadata = { customDomainRevision: "second" };
			await expect(
				worker.agentCapOperationWorkflow({ operationId: id }),
			).rejects.toThrow("Organization domain changed");
			expect(mocks.provider).not.toHaveBeenCalled();
			expect(database.operations[0]?.state).toBe("failed");
			expect(database.organization.customDomain).toBe(next);
		});
		it("persists an explicitly empty legacy workspace through JSON serialization", async () => {
			database.organization.customDomain = null;
			database.organization.metadata = null;
			expect((await submit(method)).status).toBe(200);
			expect(database.operations[0]?.payload).toMatchObject({
				expectedDomain: { host: null, revision: null },
			});
		});
	},
);
