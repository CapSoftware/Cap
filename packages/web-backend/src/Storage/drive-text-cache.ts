import type * as Db from "@cap/database/schema";

type StorageObjectRow = typeof Db.storageObjects.$inferSelect;

type Entry = { version: string; text: string; expiresAt: number };

const MAX_TEXT_LENGTH = 2_000_000;
const MAX_TOTAL_LENGTH = 16_000_000;
const MAX_ENTRIES = 1_000;
const TTL_MS = 5 * 60_000;

const entries = new Map<string, Entry>();
let totalLength = 0;

// Only read-only callers opt in. Reads that feed a write always go to Drive, so a
// revision check or an edit never works from cached text.
export type ObjectReadOptions = { allowCachedText?: boolean };

export const isCacheableDriveTextKey = (key: string) => key.endsWith(".vtt");

// Every Cap write to a Drive object starts a new resumable session and stores its
// (randomly salted, encrypted) URL on the row, copies get a new file id and
// recovery rewrites the row, so any write gives a new version. The TTL only bounds
// edits made directly in Google Drive, which Cap cannot see.
export const driveObjectVersion = (object: StorageObjectRow) =>
	JSON.stringify([
		object.id,
		object.providerObjectId,
		object.uploadSessionUrl,
		object.uploadStatus,
		object.contentLength,
		object.updatedAt.getTime(),
	]);

export const driveTextVersion = (object: StorageObjectRow) =>
	object.uploadStatus === "complete" ? driveObjectVersion(object) : null;

const cacheKey = (integrationId: string, key: string) =>
	`${integrationId}\u0000${key}`;

const remove = (key: string) => {
	const entry = entries.get(key);
	if (!entry) return;
	entries.delete(key);
	totalLength -= entry.text.length;
};

export const readDriveText = (
	integrationId: string,
	key: string,
	version: string,
	now = Date.now(),
) => {
	const id = cacheKey(integrationId, key);
	const entry = entries.get(id);
	if (!entry) return null;
	if (entry.version !== version || entry.expiresAt <= now) {
		remove(id);
		return null;
	}
	entries.delete(id);
	entries.set(id, entry);
	return entry.text;
};

export const writeDriveText = (
	integrationId: string,
	key: string,
	version: string,
	text: string,
	now = Date.now(),
) => {
	const id = cacheKey(integrationId, key);
	remove(id);
	if (text.length > MAX_TEXT_LENGTH) return;
	entries.set(id, { version, text, expiresAt: now + TTL_MS });
	totalLength += text.length;
	for (const oldest of entries.keys()) {
		if (totalLength <= MAX_TOTAL_LENGTH && entries.size <= MAX_ENTRIES) break;
		remove(oldest);
	}
};

export const clearDriveTextCache = () => {
	entries.clear();
	totalLength = 0;
};
