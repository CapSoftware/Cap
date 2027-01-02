import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { createConnection } from "mysql2/promise";

const url = process.env.CAP_INFRA_TEST_DATABASE_URL;
export const hasTestDatabase = Boolean(url);

export function getTestDatabaseUrl() {
	if (!url) throw new Error("Missing test database URL");
	const { protocol, hostname, pathname, search } = new URL(url);
	if (
		protocol !== "mysql:" ||
		!["localhost", "127.0.0.1", "[::1]"].includes(hostname) ||
		!/^\/cap_infra_[a-z0-9_]+$/.test(pathname) ||
		search
	)
		throw new Error("Expected an isolated local test database");
	return url;
}

export async function withTestDatabase(
	run: (db: MySql2Database) => Promise<void>,
) {
	const connection = await createConnection(getTestDatabaseUrl());
	const rollback = new Error("Roll back test data");
	try {
		await drizzle(connection).transaction(async (tx) => {
			await run(tx);
			throw rollback;
		});
	} catch (error) {
		if (error !== rollback) throw error;
	} finally {
		await connection.end();
	}
}
