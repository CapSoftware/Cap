import "server-only";

import { createHash } from "node:crypto";
import { db } from "@cap/database";
import { nanoId } from "@cap/database/helpers";
import * as Db from "@cap/database/schema";
import { userIsPro } from "@cap/utils";
import type { User } from "@cap/web-domain";
import { and, eq, lte } from "drizzle-orm";

const operation = "mcp_import_url";
const keepForMs = 24 * 60 * 60 * 1_000;
export const importLeaseMs = 3 * 60 * 1_000;

const hash = (value: string) =>
	createHash("sha256").update(value).digest("hex");

const recordFor = (userId: string, key: string) =>
	and(
		eq(Db.agentApiIdempotency.userId, userId as User.UserId),
		eq(Db.agentApiIdempotency.operation, operation),
		eq(Db.agentApiIdempotency.keyHash, hash(key)),
	);

export type ImportRecord = {
	requestHash: string;
	state: "pending" | "complete";
	response: unknown;
};

export const readImportRecord = async (
	userId: string,
	key: string,
): Promise<ImportRecord | null> => {
	const [record] = await db()
		.select({
			requestHash: Db.agentApiIdempotency.requestHash,
			state: Db.agentApiIdempotency.state,
			response: Db.agentApiIdempotency.response,
			expiresAt: Db.agentApiIdempotency.expiresAt,
		})
		.from(Db.agentApiIdempotency)
		.where(recordFor(userId, key))
		.limit(1);
	if (!record || record.expiresAt.getTime() <= Date.now()) return null;
	return {
		requestHash: record.requestHash,
		state: record.state,
		response: record.response,
	};
};

export const startImportRecord = async (
	userId: string,
	key: string,
	requestHash: string,
) => {
	await db()
		.delete(Db.agentApiIdempotency)
		.where(
			and(
				recordFor(userId, key),
				lte(Db.agentApiIdempotency.expiresAt, new Date()),
			),
		);
	try {
		await db()
			.insert(Db.agentApiIdempotency)
			.values({
				id: nanoId(),
				userId: userId as User.UserId,
				operation,
				keyHash: hash(key),
				requestHash,
				expiresAt: new Date(Date.now() + importLeaseMs),
			});
		return true;
	} catch {
		return false;
	}
};

export const renewImportRecord = (
	userId: string,
	key: string,
	response?: unknown,
) =>
	db()
		.update(Db.agentApiIdempotency)
		.set({
			expiresAt: new Date(Date.now() + importLeaseMs),
			...(response === undefined ? {} : { response }),
		})
		.where(
			and(recordFor(userId, key), eq(Db.agentApiIdempotency.state, "pending")),
		);

export const finishImportRecord = (
	userId: string,
	key: string,
	response: unknown,
) =>
	db()
		.update(Db.agentApiIdempotency)
		.set({
			state: "complete",
			statusCode: 200,
			response,
			expiresAt: new Date(Date.now() + keepForMs),
		})
		.where(
			and(recordFor(userId, key), eq(Db.agentApiIdempotency.state, "pending")),
		);

export const dropImportRecord = (userId: string, key: string) =>
	db()
		.delete(Db.agentApiIdempotency)
		.where(
			and(recordFor(userId, key), eq(Db.agentApiIdempotency.state, "pending")),
		);

export const accountIsPro = async (userId: string) => {
	const [account] = await db()
		.select({
			stripeSubscriptionStatus: Db.users.stripeSubscriptionStatus,
			thirdPartyStripeSubscriptionId: Db.users.thirdPartyStripeSubscriptionId,
		})
		.from(Db.users)
		.where(eq(Db.users.id, userId as User.UserId))
		.limit(1);
	return account ? userIsPro(account) : false;
};
