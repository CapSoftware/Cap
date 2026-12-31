import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import mysql, { type Connection } from "mysql2/promise";
import {
	identityConflictLimit,
	readQueueHealth,
} from "../../packages/database/loops/health";

const url = process.env.LOOPS_ACTIVATION_READONLY_TEST_URL;

describe.skipIf(!url)("queue health SQL", () => {
	let database: Connection;
	beforeAll(async () => {
		if (!url) throw new Error("Missing test connection");
		database = await mysql.createConnection({ uri: url, timezone: "Z" });
		// Session-scoped, so nothing outlives this connection.
		await database.query(
			"CREATE TEMPORARY TABLE loops_sync_jobs (userId varchar(15) PRIMARY KEY,failures int NOT NULL DEFAULT 0,lastError varchar(64),nextAttemptAt datetime NOT NULL)",
		);
	});
	afterAll(async () => {
		await database?.end();
	});

	async function jobs(rows: [string, number, string | null, number][]) {
		await database.query("DELETE FROM loops_sync_jobs");
		for (const [userId, failures, lastError, dueMinutes] of rows)
			await database.execute(
				"INSERT INTO loops_sync_jobs VALUES (?,?,?,DATE_ADD(UTC_TIMESTAMP(),INTERVAL ? MINUTE))",
				[userId, failures, lastError, dueMinutes],
			);
	}

	test("identity conflicts are counted apart from failures and overdue work", async () => {
		await jobs([
			["synced", 0, null, 60],
			["conflict-a", 1294, "identity_conflict", 1440],
			["conflict-b", 25, "identity_conflict", -60],
			["held", 4, "identity_change_held", -60],
		]);
		expect(await readQueueHealth(database)).toMatchObject({
			healthy: true,
			totalJobs: 4,
			overdueJobs: 0,
			failingJobs: 0,
			identityConflicts: 2,
		});
	});

	test("conflicts above the limit fail health", async () => {
		await jobs([
			["synced", 0, null, 60],
			...Array.from(
				{ length: identityConflictLimit + 1 },
				(_, index): [string, number, string | null, number] => [
					`conflict-${index}`,
					3,
					"identity_conflict",
					1440,
				],
			),
		]);
		expect(await readQueueHealth(database)).toMatchObject({
			healthy: false,
			failingJobs: 0,
			identityConflicts: identityConflictLimit + 1,
		});
	});

	test("an outage still fails health alongside a conflict", async () => {
		await jobs([
			["conflict", 30, "identity_conflict", 1440],
			["rate-limited", 3, "loops_http_429", 30],
			["stalled", 0, null, -10],
		]);
		expect(await readQueueHealth(database)).toMatchObject({
			healthy: false,
			overdueJobs: 1,
			failingJobs: 1,
			identityConflicts: 1,
		});
	});
});
