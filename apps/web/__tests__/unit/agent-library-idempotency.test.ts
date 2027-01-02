import * as Db from "@cap/database/schema";
import type { DbClient } from "@cap/web-backend";
import { Organisation, User } from "@cap/web-domain";
import type { SQL } from "drizzle-orm";
import { MySqlDialect, type MySqlTable } from "drizzle-orm/mysql-core";
import { Effect, Schema } from "effect";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import {
	agentTranscriptMutationIdentity,
	agentTranscriptRevision,
} from "@/lib/agent-api";

const mocks = vi.hoisted(() => ({
	db: vi.fn(),
	userId: "user_one",
	scopes: ["caps:read", "library:write"],
	restart: vi.fn(),
	isPro: vi.fn(),
	role: "owner",
	member: true,
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database/auth/auth-options", () => ({ authOptions: () => ({}) }));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: mocks.db,
}));

vi.mock("@cap/utils", async (original) => ({
	...(await original<typeof import("@cap/utils")>()),
	userIsPro: mocks.isPro,
}));
vi.mock("@/lib/loom-csv-import", () => ({
	extractLoomVideoId: () => "loom-1234567890",
	restartExistingLoomImport: mocks.restart,
}));

type Row = Record<string, unknown>;

function matches(condition: SQL | undefined, row: Row) {
	if (!condition) return true;
	const query = new MySqlDialect().sqlToQuery(condition);
	let parameterIndex = 0;
	return query.sql
		.replaceAll("(", "")
		.replaceAll(")", "")
		.split(" and ")
		.every((clause) => {
			const match = /^`[^`]+`\.`([^`]+)` = \?$/.exec(clause);
			if (!match?.[1]) throw new Error(`Unexpected predicate: ${clause}`);
			return row[match[1]] === query.params[parameterIndex++];
		});
}

function makeDatabase() {
	const tables = new Map<MySqlTable, Row[]>([
		[Db.agentApiIdempotency, []],
		[Db.agentApiOperations, []],
		[Db.folders, []],
		[Db.spaces, []],
		[Db.spaceMembers, []],
	]);
	const rowsFor = (table: MySqlTable) => {
		const rows = tables.get(table);
		if (!rows) throw new Error("Unexpected table");
		return rows;
	};
	const client = {
		select: (fields?: Record<string, unknown>) => {
			let table: MySqlTable;
			let condition: SQL | undefined;
			const rows = () => {
				if (table === Db.agentApiKeys) {
					return [
						{
							id: mocks.userId,
							email: "test@example.com",
							activeOrganizationId: "org_one",
							tokenId: "token_one",
							scopes: mocks.scopes,
							expiresAt: new Date(Date.now() + 60_000),
							revokedAt: null,
							lastUsedAt: new Date(),
						},
					];
				}
				if (table === Db.users) return [{ stripeSubscriptionStatus: "active" }];
				if (table === Db.organizationMembers) {
					if (!mocks.member) return [];
					return fields && "ownerId" in fields
						? [
								{
									id: "org_one",
									name: "Team",
									ownerId: mocks.userId,
									role: "owner",
									hasProSeat: false,
									ownerSubscriptionStatus: null,
									ownerThirdPartySubscriptionId: null,
									createdAt: new Date(0),
									updatedAt: new Date(0),
								},
							]
						: [{ id: "member_one", role: mocks.role, hasProSeat: false }];
				}
				return rowsFor(table).filter((row) => matches(condition, row));
			};
			const query = {
				from: (value: MySqlTable) => {
					table = value;
					return query;
				},
				innerJoin: () => query,
				where: (value: SQL | undefined) => {
					condition = value;
					return query;
				},
				limit: () =>
					Object.assign(Promise.resolve(rows()), {
						for: async () => rows(),
					}),
				orderBy: async () => rows(),
			};
			return query;
		},
		insert: (table: MySqlTable) => ({
			values: (value: Row) => {
				if (
					table !== Db.agentApiIdempotency ||
					!rowsFor(table).some(
						(row) =>
							row.userId === value.userId &&
							row.operation === value.operation &&
							row.keyHash === value.keyHash,
					)
				)
					rowsFor(table).push({ state: "pending", ...value });
				return Object.assign(Promise.resolve(), {
					onDuplicateKeyUpdate: async () => {},
				});
			},
		}),
		delete: (table: MySqlTable) => ({
			where: async (condition: SQL) => {
				tables.set(
					table,
					rowsFor(table).filter((row) => !matches(condition, row)),
				);
			},
		}),
		update: (table: MySqlTable) => ({
			set: (patch: Row) => ({
				where: async (condition: SQL | undefined) => {
					const rows = rowsFor(table).filter((row) => matches(condition, row));
					for (const row of rows) Object.assign(row, patch);
					return [{ affectedRows: rows.length }];
				},
			}),
		}),
		transaction: <T>(callback: (tx: DbClient) => Promise<T>) =>
			callback(client as unknown as DbClient),
	};
	return { client, rowsFor };
}

describe("agent mutation idempotency", () => {
	let POST: typeof import("@/app/api/v1/[...route]/route").POST;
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
		({ POST } = await import("@/app/api/v1/[...route]/route"));
	});

	beforeEach(() => {
		database = makeDatabase();
		mocks.db.mockReturnValue(database.client);
		mocks.userId = "user_one";
		mocks.member = true;
		mocks.role = "owner";
		mocks.isPro.mockReturnValue(true);
		mocks.scopes = ["caps:read", "library:write"];
	});

	it("replays transcript saves across the VTT escaping change without conflating new edits", async () => {
		const { Database } = await import("@cap/web-backend");
		const { runAgentMutation } = await import("@/lib/agent-write");
		const id = "cap_one";
		const expectedRevision = agentTranscriptRevision("original");
		const identity = (text: string, revision = expectedRevision) =>
			agentTranscriptMutationIdentity(id, revision, [
				{ startMs: 0, endMs: 1000, text },
			]);
		let writes = 0;
		const save = (
			idempotencyKey: string,
			input: { request: unknown; legacyRequest?: () => unknown },
		) =>
			runAgentMutation({
				principal: {
					id: User.UserId.make(mocks.userId),
					email: "test@example.com",
					activeOrganizationId: Organisation.OrganisationId.make("org_one"),
					scopes: new Set(["caps:write"]),
					tokenId: "token_one",
					tokenKind: "agent",
					expiresAt: null,
				},
				operation: "replace_transcript",
				idempotencyKey,
				...input,
				requestId: "request_one",
				decodeReplay: Schema.decodeUnknownSync(Schema.String),
				execute: async () => ({ state: "success", response: String(++writes) }),
			}).pipe(
				Effect.provide(Database.Default),
				Effect.either,
				Effect.runPromise,
			);

		const original = await save("old-transcript", {
			request: {
				id,
				expectedRevision,
				desiredRevision: agentTranscriptRevision(
					"WEBVTT\n\n1\n00:00:00.000 --> 00:00:01.000\nJean Luc & <team>\n",
				),
			},
		});
		expect(original).toMatchObject({ right: "1" });
		const text = "Jean\u00a0Luc & <team>";
		const retry = identity(text);
		expect(await save("old-transcript", retry)).toEqual(original);
		expect(
			await save(
				"old-transcript",
				identity(text, agentTranscriptRevision("other")),
			),
		).toMatchObject({ left: { code: "IDEMPOTENCY_CONFLICT" } });
		expect(await save("old-transcript", identity("Changed"))).toMatchObject({
			left: { code: "IDEMPOTENCY_CONFLICT" },
		});
		const current = await save("new-transcript", retry);
		expect(current).toMatchObject({ right: "2" });
		expect(await save("new-transcript", identity(text))).toEqual(current);
		expect(
			await save("new-transcript", identity("Jean Luc & <team>")),
		).toMatchObject({
			left: { code: "IDEMPOTENCY_CONFLICT" },
		});
		expect(writes).toBe(2);
	});

	describe("Loom retries", () => {
		const submit = (payload = {}) =>
			POST(
				new Request(
					"http://localhost/api/v1/organizations/org_one/imports/loom",
					{
						method: "POST",
						headers: {
							Authorization: `Bearer cap_cli_${"a".repeat(43)}`,
							"Content-Type": "application/json",
							"X-Cap-Confirmation": "user",
							"Idempotency-Key": "import-retry-key",
						},
						body: JSON.stringify({
							loomUrl: "https://www.loom.com/share/loom-1234567890",
							...payload,
						}),
					},
				),
			);
		beforeEach(() => {
			mocks.role = "member";
			mocks.scopes = ["caps:read", "caps:write", "organizations:members"];
			mocks.restart.mockReset();
		});
		it.each(["membership", "scope", "manager", "plan"])(
			"refuses a retry without the required %s",
			async (gate) => {
				if (gate === "membership") mocks.member = false;
				if (gate === "scope") mocks.scopes = ["caps:read"];
				if (gate === "plan") mocks.isPro.mockReturnValue(false);
				const res = await submit(
					gate === "manager" ? { ownerEmail: "someone@example.org" } : {},
				);
				expect(res.status).toBe(403);
				expect(mocks.restart).not.toHaveBeenCalled();
			},
		);
		it.each([
			"This Loom import is already restarting.",
			"We're confirming whether your Loom import started. Please contact support before retrying.",
		])("keeps the retry message: %s", async (message) => {
			mocks.restart.mockResolvedValueOnce({ success: false, error: message });
			const res = await submit();
			expect(res.status).toBe(409);
			expect(await res.json()).toMatchObject({ code: "CONFLICT", message });
		});

		it("uses the same conflict as a changed request after a saved response", async () => {
			mocks.restart.mockResolvedValueOnce({
				success: false,
				errorCode: "idempotency_conflict",
			});
			const res = await submit();
			expect(res.status).toBe(409);
			expect(await res.json()).toMatchObject({
				code: "IDEMPOTENCY_CONFLICT",
				message: "Idempotency key was already used for a different request",
			});
		});

		it("replays the operation, including its current state, without another start", async () => {
			const now = new Date();
			mocks.restart.mockImplementation(
				async ({ agent }: { agent: { operationId: string } }) => {
					database.rowsFor(Db.agentApiOperations).push({
						id: agent.operationId,
						userId: mocks.userId,
						kind: "import_loom",
						resourceId: "org_one",
						resultResourceId: "original",
						state: "queued",
						createdAt: now,
						updatedAt: now,
					});
					return { success: true, videoId: "original" };
				},
			);
			const first = await submit();
			expect(first.status).toBe(200);
			const op = await first.json();
			expect(op).toMatchObject({
				kind: "import_loom",
				state: "queued",
				resultResourceId: "original",
			});
			const row = database.rowsFor(Db.agentApiOperations)[0];
			if (!row) throw new Error("Expected retry operation");
			row.state = "failed";
			const replay = await submit();
			expect(await replay.json()).toMatchObject({ ...op, state: "failed" });
			expect(mocks.restart).toHaveBeenCalledTimes(1);
		});
	});

	const request = (kind: string, name = "Planning", key = "library-key-one") =>
		POST(
			new Request(`http://localhost/api/v1/organizations/org_one/${kind}`, {
				method: "POST",
				headers: {
					Authorization: `Bearer cap_cli_${"a".repeat(43)}`,
					"Content-Type": "application/json",
					"Idempotency-Key": key,
				},
				body: JSON.stringify({ name }),
			}),
		);

	for (const [kind, table] of [
		["folders", Db.folders],
		["spaces", Db.spaces],
	] as const) {
		it(`replays ${kind} without creating another resource`, async () => {
			const first = await request(kind);
			expect(first.status).toBe(200);
			const body = await first.json();
			const replay = await request(kind);
			expect(replay.status).toBe(200);
			expect(await replay.json()).toEqual(body);
			expect(database.rowsFor(table)).toHaveLength(1);
			if (kind === "spaces")
				expect(database.rowsFor(Db.spaceMembers)).toHaveLength(1);
		});

		it(`rejects a changed ${kind} payload before writing`, async () => {
			expect((await request(kind)).status).toBe(200);
			const conflict = await request(kind, "Different");
			expect(conflict.status).toBe(409);
			expect(await conflict.json()).toMatchObject({
				code: "IDEMPOTENCY_CONFLICT",
			});
			expect(database.rowsFor(table)).toHaveLength(1);
		});

		it(`allows another user to reuse the ${kind} key`, async () => {
			expect((await request(kind)).status).toBe(200);
			mocks.userId = "user_two";
			expect((await request(kind, "Other user's resource")).status).toBe(200);
			expect(database.rowsFor(table)).toHaveLength(2);
			expect(database.rowsFor(table).map((row) => row.createdById)).toEqual([
				"user_one",
				"user_two",
			]);
		});

		it(`checks scope before replaying ${kind}`, async () => {
			expect((await request(kind)).status).toBe(200);
			mocks.scopes = ["caps:read"];
			expect((await request(kind)).status).toBe(403);
			expect(database.rowsFor(table)).toHaveLength(1);
		});
	}
});
