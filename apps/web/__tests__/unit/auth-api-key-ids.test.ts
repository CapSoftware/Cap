import { createHash } from "node:crypto";
import {
	authApiKeyMatchesSessionHash,
	authApiKeyRowFor,
	authApiKeyRowIds,
	authApiKeyStoredId,
	newAuthApiKey,
} from "@cap/database/auth/api-keys";
import { mobilePushTokens } from "@cap/database/schema";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import type { SQL } from "drizzle-orm/sql";
import { beforeEach, describe, expect, it, vi } from "vitest";

const env = vi.hoisted(() => ({ CAP_HASH_AUTH_API_KEYS: false }));

vi.mock("@cap/env", () => ({ serverEnv: () => env }));

const token = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e";
const sha256 = (value: string) =>
	createHash("sha256").update(value).digest("hex");
const toQuery = (condition: SQL) => new MySqlDialect().sqlToQuery(condition);

describe("auth API key ids", () => {
	beforeEach(() => {
		env.CAP_HASH_AUTH_API_KEYS = false;
	});

	it("stores the first 36 hex characters of the key's SHA-256", () => {
		const id = authApiKeyStoredId(token);
		expect(id).toBe(sha256(token).slice(0, 36));
		expect(id).toMatch(/^[0-9a-f]{36}$/);
	});

	it("looks a key up by its hashed id, then by the key itself", () => {
		expect(authApiKeyRowIds(token)).toEqual([authApiKeyStoredId(token), token]);
		const { sql, params } = toQuery(authApiKeyRowFor(token));
		expect(sql).toContain("`auth_api_keys`.`id` in (?, ?)");
		expect(params).toEqual([authApiKeyStoredId(token), token]);
	});

	it("never matches a stored hashed id presented as a key, in any case", () => {
		const storedId = authApiKeyStoredId(token);
		for (const presented of [storedId, storedId.toUpperCase()]) {
			expect(authApiKeyRowIds(presented)).toEqual([
				authApiKeyStoredId(presented),
			]);
		}
	});

	it("writes the key itself as the row id while the flag is off", () => {
		const key = newAuthApiKey();
		expect(key.token).toMatch(
			/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/,
		);
		expect(key.id).toBe(key.token);
	});

	it("writes the hashed row id while the flag is on", () => {
		env.CAP_HASH_AUTH_API_KEYS = true;
		const key = newAuthApiKey();
		expect(key.id).toBe(authApiKeyStoredId(key.token));
		expect(authApiKeyRowIds(key.token)).toContain(key.id);
	});

	it("joins push tokens to both hashed and plain row ids", () => {
		const { sql } = toQuery(
			authApiKeyMatchesSessionHash(mobilePushTokens.sessionHash),
		);
		expect(sql).toContain(
			"`auth_api_keys`.`id` = LEFT(`mobile_push_tokens`.`sessionHash`, ?)",
		);
		expect(sql).toContain(
			"SHA2(`auth_api_keys`.`id`, 256) = `mobile_push_tokens`.`sessionHash`",
		);
	});
});
