import { instrumentDrizzleClient } from "@kubiks/otel-drizzle";
import { sql } from "drizzle-orm";
import type { AnyMySqlColumn } from "drizzle-orm/mysql-core";
import { drizzle } from "drizzle-orm/mysql2";

function databaseUrl() {
	const url = process.env.DATABASE_URL;
	if (!url) throw new Error("DATABASE_URL not found");

	if (!url.startsWith("mysql://"))
		throw new Error("DATABASE_URL is not a MySQL URL");

	return url;
}

function createDrizzle() {
	return drizzle(databaseUrl());
}

let _cached: ReturnType<typeof createDrizzle> | undefined;

export const db = () => {
	if (!_cached) {
		_cached = createDrizzle();

		instrumentDrizzleClient(_cached);
	}
	return _cached;
};

// A publisher already holds a video lock on the main pool. Drive must be
// able to commit reservations and refresh tokens even if all those connections are busy.
let driveStorage: ReturnType<typeof createDrizzle> | undefined;
export function drivePublicationStorageDb() {
	if (!driveStorage) {
		driveStorage = drizzle({
			connection: { uri: databaseUrl(), connectionLimit: 2, maxIdle: 1 },
		});
		instrumentDrizzleClient(driveStorage);
	}
	return driveStorage;
}

// Use the incoming value if one exists, else fallback to the DBs existing value.
export const updateIfDefined = <T>(v: T | undefined, col: AnyMySqlColumn) =>
	sql`COALESCE(${v === undefined ? sql`NULL` : v}, ${col})`;
