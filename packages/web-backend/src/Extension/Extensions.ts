import { resolveOrCreateActiveOrganization } from "@cap/database/organization-pointer";
import * as Db from "@cap/database/schema";
import { userIsPro } from "@cap/utils";
import type { Organisation, User } from "@cap/web-domain";
import * as Dz from "drizzle-orm";
import { Data, Effect, Option } from "effect";

import { Database } from "../Database.ts";

const AUTH_KEY_MINT_WINDOW_MS = 60 * 60 * 1000;
const AUTH_KEY_MINT_LIMIT = 10;

export class AuthKeyMintRateLimited extends Data.TaggedError(
	"AuthKeyMintRateLimited",
) {}

export class AuthKeySessionExpired extends Data.TaggedError(
	"AuthKeySessionExpired",
) {}

export class Extensions extends Effect.Service<Extensions>()("Extensions", {
	effect: Effect.gen(function* () {
		const db = yield* Database;

		return {
			isUserPro: Effect.fn("Extensions.isUserPro")(function* (
				userId: User.UserId,
			) {
				const [user] = yield* db.use((db) =>
					db
						.select({
							stripeSubscriptionStatus: Db.users.stripeSubscriptionStatus,
							thirdPartyStripeSubscriptionId:
								Db.users.thirdPartyStripeSubscriptionId,
						})
						.from(Db.users)
						.where(Dz.eq(Db.users.id, userId))
						.limit(1),
				);

				return userIsPro(user ?? null);
			}),

			mintAuthKey: Effect.fn("Extensions.mintAuthKey")(function* (
				userId: User.UserId,
				authSessionVersion: number,
			) {
				const authApiKey = crypto.randomUUID();
				const mintedSince = new Date(Date.now() - AUTH_KEY_MINT_WINDOW_MS);
				const result = yield* db.use((db) =>
					db.transaction(async (tx) => {
						const [account] = await tx
							.select({ authSessionVersion: Db.users.authSessionVersion })
							.from(Db.users)
							.where(Dz.eq(Db.users.id, userId))
							.limit(1)
							.for("update");
						if (account?.authSessionVersion !== authSessionVersion) {
							return "expired" as const;
						}
						const recentKeys = await tx
							.select({ id: Db.authApiKeys.id })
							.from(Db.authApiKeys)
							.where(
								Dz.and(
									Dz.eq(Db.authApiKeys.userId, userId),
									Dz.gt(Db.authApiKeys.createdAt, mintedSince),
								),
							)
							.limit(AUTH_KEY_MINT_LIMIT);
						if (recentKeys.length >= AUTH_KEY_MINT_LIMIT) {
							return "limited" as const;
						}
						await tx.insert(Db.authApiKeys).values({
							id: authApiKey,
							userId,
							source: "extension",
						});
						return "minted" as const;
					}),
				);
				if (result === "expired") {
					return yield* Effect.fail(new AuthKeySessionExpired());
				}
				if (result === "limited") {
					return yield* Effect.fail(new AuthKeyMintRateLimited());
				}

				return authApiKey;
			}),

			revokeAuthKey: Effect.fn("Extensions.revokeAuthKey")(function* (
				userId: User.UserId,
				authApiKey: string,
			) {
				yield* db.use((db) =>
					db
						.delete(Db.authApiKeys)
						.where(
							Dz.and(
								Dz.eq(Db.authApiKeys.id, authApiKey),
								Dz.eq(Db.authApiKeys.userId, userId),
							),
						),
				);
			}),

			resolveBootstrapOrganization: Effect.fn(
				"Extensions.resolveBootstrapOrganization",
			)(function* (user: {
				id: User.UserId;
				activeOrganizationId: Organisation.OrganisationId;
			}) {
				// The extension records into whatever this returns and
				// createInstantRecording only accepts the stored active
				// organization, so a stale pointer is repaired, not returned,
				// and an account with no organization gets a personal one.
				const organization = yield* db.use((db) =>
					resolveOrCreateActiveOrganization(db, user),
				);

				return Option.fromNullable(organization);
			}),
		};
	}),
	dependencies: [Database.Default],
}) {}
