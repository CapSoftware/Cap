import { Context } from "effect";
import type { DbClient } from "../Database.ts";

export type StorageClient = Pick<
	DbClient,
	"select" | "insert" | "update" | "delete"
>;

export class StorageTransaction extends Context.Reference<StorageTransaction>()(
	"@cap/web-backend/StorageTransaction",
	{ defaultValue: (): StorageClient | undefined => undefined },
) {}
