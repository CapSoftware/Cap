import { db } from "@cap/database";
import { sql } from "drizzle-orm";

const BATCH_SIZE = 1000;

export async function runAuthApiKeyIdBackfill() {
	let updated = 0;
	for (;;) {
		const [result] = await db().execute(
			sql`UPDATE auth_api_keys SET id = LEFT(SHA2(id, 256), 36) WHERE id LIKE '%-%' LIMIT ${BATCH_SIZE}`,
		);
		const affected = (result as { affectedRows?: number }).affectedRows ?? 0;
		updated += affected;
		if (affected < BATCH_SIZE) return updated;
	}
}
