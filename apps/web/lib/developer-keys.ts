import { encrypt } from "@cap/database/crypto";
import { nanoId, nanoIdLong } from "@cap/database/helpers";
import type { developerApiKeys } from "@cap/database/schema";
import type { DeveloperKeyMode } from "@cap/database/types";
import { hashKey } from "@/lib/developer-key-hash";
import {
	DEVELOPER_KEY_PREFIXES,
	type DeveloperKeyType,
} from "@/lib/infra-test-mode";

export const DEVELOPER_KEY_PREFIX_LENGTH = 12;

type KeyRow = typeof developerApiKeys.$inferInsert;

async function mintKey(
	appId: string,
	keyType: DeveloperKeyType,
	mode: DeveloperKeyMode,
) {
	const raw = `${DEVELOPER_KEY_PREFIXES[mode][keyType]}${nanoIdLong()}`;
	const [keyHash, encryptedKey] = await Promise.all([
		hashKey(raw),
		encrypt(raw),
	]);
	const row: KeyRow = {
		id: nanoId(),
		appId,
		keyType,
		mode,
		keyPrefix: raw.slice(0, DEVELOPER_KEY_PREFIX_LENGTH),
		keyHash,
		encryptedKey,
	};
	return { raw, row };
}

export async function mintDeveloperKeyPair(
	appId: string,
	mode: DeveloperKeyMode,
) {
	const [publicKey, secretKey] = await Promise.all([
		mintKey(appId, "public", mode),
		mintKey(appId, "secret", mode),
	]);
	return {
		mode,
		publicKey: publicKey.raw,
		secretKey: secretKey.raw,
		publicKeyId: publicKey.row.id as string,
		secretKeyId: secretKey.row.id as string,
		rows: [publicKey.row, secretKey.row],
	};
}
