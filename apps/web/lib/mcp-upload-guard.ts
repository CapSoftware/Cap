import "server-only";

import { createHash } from "node:crypto";
import { db } from "@cap/database";
import * as Db from "@cap/database/schema";
import { userIsPro } from "@cap/utils";
import type { User } from "@cap/web-domain";
import { and, eq, gt } from "drizzle-orm";

export const findCompletedUpload = async (
	userId: string,
	idempotencyKey: string,
) => {
	const [record] = await db()
		.select({ response: Db.agentApiIdempotency.response })
		.from(Db.agentApiIdempotency)
		.where(
			and(
				eq(Db.agentApiIdempotency.userId, userId as User.UserId),
				eq(Db.agentApiIdempotency.operation, "create_upload"),
				eq(
					Db.agentApiIdempotency.keyHash,
					createHash("sha256").update(idempotencyKey).digest("hex"),
				),
				eq(Db.agentApiIdempotency.state, "complete"),
				gt(Db.agentApiIdempotency.expiresAt, new Date()),
			),
		)
		.limit(1);
	const response = record?.response as
		| { id?: unknown; shareUrl?: unknown }
		| null
		| undefined;
	return typeof response?.id === "string" &&
		typeof response.shareUrl === "string"
		? { id: response.id, shareUrl: response.shareUrl }
		: null;
};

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
