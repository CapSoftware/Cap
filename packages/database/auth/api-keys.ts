import { createHash, randomUUID } from "node:crypto";
import { serverEnv } from "@cap/env";
import { type AnyColumn, inArray, or, type SQL, sql } from "drizzle-orm";
import { authApiKeys } from "../schema";

// Hashed row ids keep the column's 36 characters: 144 bits of SHA-256, more than the
// 122 random bits of the UUID it covers. They never contain "-", so a plain-id lookup
// limited to UUID-shaped keys can never match one, whatever the column collation.
const STORED_ID_LENGTH = 36;
const PLAIN_KEY_PATTERN =
	/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export const authApiKeyStoredId = (token: string) =>
	createHash("sha256").update(token).digest("hex").slice(0, STORED_ID_LENGTH);

export const authApiKeyRowIds = (token: string) =>
	PLAIN_KEY_PATTERN.test(token)
		? [authApiKeyStoredId(token), token]
		: [authApiKeyStoredId(token)];

export const authApiKeyRowFor = (token: string) =>
	inArray(authApiKeys.id, authApiKeyRowIds(token));

export const newAuthApiKey = () => {
	const token = randomUUID();
	return {
		token,
		id: serverEnv().CAP_HASH_AUTH_API_KEYS ? authApiKeyStoredId(token) : token,
	};
};

export const authApiKeyMatchesSessionHash = (sessionHash: AnyColumn): SQL =>
	or(
		sql`${authApiKeys.id} = LEFT(${sessionHash}, ${STORED_ID_LENGTH})`,
		sql`SHA2(${authApiKeys.id}, 256) = ${sessionHash}`,
	) as SQL;
