import mysql, { type Connection, type RowDataPacket } from "mysql2/promise";

export type LoopsHealth = {
	healthy: boolean;
	checkedAt: string;
	totalJobs: number;
	overdueJobs: number;
	failingJobs: number;
	identityConflicts: number;
};

const expectedHolds = [
	"signup_not_complete",
	"user_removed",
	"identity_change_held",
	"remote_contact_removed",
];
const heldErrors = [...expectedHolds, "identity_conflict"];

// Contacts owned by another user id need a manual fix in Loops. A few of them
// are routine; many at once points at a sync problem rather than bad contacts.
export const identityConflictLimit = 5;

export function queueHealth(
	counts: Partial<
		Record<
			"totalJobs" | "overdueJobs" | "failingJobs" | "identityConflicts",
			unknown
		>
	>,
): LoopsHealth {
	const totalJobs = Number(counts.totalJobs);
	const overdueJobs = Number(counts.overdueJobs);
	const failingJobs = Number(counts.failingJobs);
	const identityConflicts = Number(counts.identityConflicts);
	if (
		![totalJobs, overdueJobs, failingJobs, identityConflicts].every(
			(value) => Number.isSafeInteger(value) && value >= 0,
		)
	)
		throw new Error("invalid_queue_health");
	return {
		healthy:
			totalJobs > 0 &&
			overdueJobs === 0 &&
			failingJobs === 0 &&
			identityConflicts <= identityConflictLimit,
		checkedAt: new Date().toISOString(),
		totalJobs,
		overdueJobs,
		failingJobs,
		identityConflicts,
	};
}

export async function readQueueHealth(
	database: Connection,
): Promise<LoopsHealth> {
	const [rows] = await database.query<RowDataPacket[]>(
		{
			sql: "SELECT COUNT(*) AS totalJobs,COALESCE(SUM(nextAttemptAt<DATE_SUB(UTC_TIMESTAMP(),INTERVAL 5 MINUTE) AND COALESCE(lastError,'') NOT IN (?)),0) AS overdueJobs,COALESCE(SUM(failures>=3 AND COALESCE(lastError,'') NOT IN (?)),0) AS failingJobs,COALESCE(SUM(lastError='identity_conflict'),0) AS identityConflicts FROM loops_sync_jobs",
			timeout: 10_000,
		},
		[heldErrors, heldErrors],
	);
	const row = rows[0];
	return queueHealth({
		totalJobs: row?.totalJobs,
		overdueJobs: row?.overdueJobs,
		failingJobs: row?.failingJobs,
		identityConflicts: row?.identityConflicts,
	});
}

export async function readLoopsHealth(): Promise<LoopsHealth> {
	if (
		process.env.LOOPS_SYNC_ENABLED !== "true" ||
		process.env.LOOPS_SYNC_MODE !== "production" ||
		process.env.LOOPS_ENROLLMENT_ENABLED !== "true"
	)
		return {
			healthy: false,
			checkedAt: new Date().toISOString(),
			totalJobs: 0,
			overdueJobs: 0,
			failingJobs: 0,
			identityConflicts: 0,
		};
	if (!process.env.DATABASE_URL) throw new Error("missing_database_url");
	const database = await mysql.createConnection({
		uri: process.env.DATABASE_URL,
		timezone: "Z",
		connectTimeout: 10_000,
	});
	try {
		return await readQueueHealth(database);
	} finally {
		await database.end();
	}
}
