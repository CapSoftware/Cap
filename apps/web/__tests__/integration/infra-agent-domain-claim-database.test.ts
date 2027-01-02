import { randomUUID } from "node:crypto";
import { agentApiOperations } from "@cap/database/schema";
import type { User } from "@cap/web-domain";
import { inArray } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { createPool, type Pool } from "mysql2/promise";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { claimOperation } from "@/workflows/agent-cap-operation";

vi.mock("@cap/database", () => ({ db: () => database }));
vi.mock("@cap/web-backend/src/Storage/index", () => ({ Storage: {} }));
vi.mock("@cap/web-backend/src/Organisations/index", () => ({
	Organisations: {},
}));
vi.mock("@/lib/ai-generation-entitlement", () => ({}));
vi.mock("@/lib/sync-video-storage-names", () => ({}));
vi.mock("@/lib/workflow-runtime", () => ({}));

const databaseUrl = process.env.CAP_INFRA_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
let database: MySql2Database;

describe.runIf(Boolean(databaseUrl))("concurrent domain claims", () => {
	let pool: Pool;

	beforeAll(() => {
		if (!databaseUrl) throw new Error("Missing isolated test database URL.");
		const url = new URL(databaseUrl);
		if (
			url.protocol !== "mysql:" ||
			!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
			!/^\/cap_infra_[a-z0-9_]+$/.test(url.pathname)
		)
			throw new Error("These tests require a session-scoped local database.");
		pool = createPool({ uri: databaseUrl, connectionLimit: 2 });
		database = drizzle(pool);
	});

	afterAll(async () => {
		await pool?.end();
	});

	it.each([
		["different hostnames", "other.example.com", 2],
		["the same hostname", "VIDEOS.example.com", 1],
	] as const)(
		"claims jobs for %s without leaking a database deadlock",
		async (_, second, expected) => {
			const operations = ["videos.example.com", second].map((domain) => ({
				id: id(),
				userId: id() as User.UserId,
				kind: "set_organization_domain" as const,
				resourceId: id(),
				payload: { domain },
			}));
			const ownRows = inArray(
				agentApiOperations.id,
				operations.map(({ id }) => id),
			);
			await database.insert(agentApiOperations).values(operations);
			try {
				const claims = await Promise.allSettled(
					operations.map(({ id }) => claimOperation(id)),
				);
				for (const claim of claims) {
					if (claim.status === "rejected") {
						expect(claim.reason).toMatchObject({
							message: "Another operation is setting this domain",
						});
					}
				}
				expect(claims.filter((c) => c.status === "fulfilled")).toHaveLength(
					expected,
				);
				const rows = await database
					.select()
					.from(agentApiOperations)
					.where(ownRows);
				expect(rows.filter((row) => row.state === "running")).toHaveLength(
					expected,
				);
			} finally {
				await database.delete(agentApiOperations).where(ownRows);
			}
		},
	);
});
