import { serverEnv } from "@cap/env";
import { decrypt, encrypt } from "../crypto.ts";

const SEALED_PREFIX = "enc:v1:";

export async function sealAccountToken(
	value: string | null | undefined,
): Promise<string | null | undefined> {
	const env = serverEnv();
	if (
		!value ||
		!env.CAP_ENCRYPT_ACCOUNT_TOKENS ||
		!env.DATABASE_ENCRYPTION_KEY
	)
		return value;
	return `${SEALED_PREFIX}${await encrypt(value)}`;
}

export async function openAccountToken(
	value: string | null | undefined,
): Promise<string | null> {
	if (!value) return null;
	if (!value.startsWith(SEALED_PREFIX)) return value;
	return decrypt(value.slice(SEALED_PREFIX.length));
}
