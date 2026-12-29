import { isProSubscription, proEntitlementStatus, stripe } from "@cap/utils";
import { User } from "@cap/web-domain";
import { and, eq, isNull, ne } from "drizzle-orm";
import type { MySql2Database } from "drizzle-orm/mysql2";
import type Stripe from "stripe";
import { developerCreditAccounts, organizationSso, users } from "../schema.ts";

export const STRIPE_CUSTOMER_LOOKUP_LIMIT = 10;

export type StripeCustomerUser = Pick<
	typeof users.$inferSelect,
	"id" | "email" | "stripeCustomerId"
> &
	Partial<Pick<typeof users.$inferSelect, "name" | "lastName">>;

export type EnsureStripeCustomerOptions = {
	includeName?: boolean;
	updateIdempotencyKey?: string;
	createIdempotencyKey?: string;
};

type StripeCustomerOwnershipDb = Pick<MySql2Database, "select" | "update">;

// Email lookup can return a customer whose Stripe email changed to another
// user's login address, or a customer left behind by a deleted account. Prefer
// the caller's own customer, then untagged customers, then customers tagged
// with another userId (verified against the DB before claiming).
export function orderStripeCustomerCandidates(
	customers: ReadonlyArray<Stripe.Customer | Stripe.DeletedCustomer>,
	userId: string,
): Stripe.Customer[] {
	const ownedBySelf: Stripe.Customer[] = [];
	const untagged: Stripe.Customer[] = [];
	const taggedByOther: Stripe.Customer[] = [];

	for (const customer of customers) {
		if (customer.deleted) continue;
		const ownerUserId = customer.metadata?.userId?.trim() || null;
		if (ownerUserId === userId) {
			ownedBySelf.push(customer);
		} else if (!ownerUserId) {
			untagged.push(customer);
		} else {
			taggedByOther.push(customer);
		}
	}

	return [...ownedBySelf, ...untagged, ...taggedByOther];
}

export async function isStripeCustomerOwnedByAnotherUser(
	db: Pick<MySql2Database, "select">,
	customer: Pick<Stripe.Customer, "id" | "metadata">,
	userId: User.UserId,
): Promise<boolean> {
	const claimedBy = customer.metadata?.userId?.trim() || null;
	if (claimedBy && claimedBy !== userId) {
		const [claimedOwner] = await db
			.select({ id: users.id })
			.from(users)
			.where(eq(users.id, User.UserId.make(claimedBy)))
			.limit(1);
		if (claimedOwner) return true;
	}

	const [otherUser, otherSsoBilling, otherDeveloperAccount] = await Promise.all(
		[
			db
				.select({ id: users.id })
				.from(users)
				.where(
					and(eq(users.stripeCustomerId, customer.id), ne(users.id, userId)),
				)
				.limit(1),
			db
				.select({ organizationId: organizationSso.organizationId })
				.from(organizationSso)
				.where(
					and(
						eq(organizationSso.stripeCustomerId, customer.id),
						ne(organizationSso.purchasedByUserId, userId),
					),
				)
				.limit(1),
			db
				.select({ id: developerCreditAccounts.id })
				.from(developerCreditAccounts)
				.where(
					and(
						eq(developerCreditAccounts.stripeCustomerId, customer.id),
						ne(developerCreditAccounts.ownerId, userId),
					),
				)
				.limit(1),
		],
	);

	return Boolean(
		otherUser[0] || otherSsoBilling[0] || otherDeveloperAccount[0],
	);
}

async function resolveOrCreateStripeCustomer(
	db: Pick<MySql2Database, "select">,
	user: StripeCustomerUser,
	options?: EnsureStripeCustomerOptions,
): Promise<Stripe.Customer> {
	const email = user.email.trim();
	const candidates = email
		? orderStripeCustomerCandidates(
				(
					await stripe().customers.list({
						email,
						limit: STRIPE_CUSTOMER_LOOKUP_LIMIT,
					})
				).data,
				user.id,
			)
		: [];

	let claimable: Stripe.Customer | undefined;
	for (const candidate of candidates) {
		if (!(await isStripeCustomerOwnedByAnotherUser(db, candidate, user.id))) {
			claimable = candidate;
			break;
		}
	}

	const fullName =
		options?.includeName && user.name?.trim()
			? [user.name, user.lastName].filter(Boolean).join(" ")
			: undefined;

	if (claimable) {
		const updateParams: Stripe.CustomerUpdateParams = {
			...(fullName ? { name: fullName } : {}),
			metadata: {
				...claimable.metadata,
				userId: user.id,
			},
		};
		return options?.updateIdempotencyKey
			? stripe().customers.update(claimable.id, updateParams, {
					idempotencyKey: options.updateIdempotencyKey,
				})
			: stripe().customers.update(claimable.id, updateParams);
	}

	const createParams: Stripe.CustomerCreateParams = {
		email: user.email,
		...(fullName ? { name: fullName } : {}),
		metadata: {
			userId: user.id,
		},
	};
	return options?.createIdempotencyKey
		? stripe().customers.create(createParams, {
				idempotencyKey: options.createIdempotencyKey,
			})
		: stripe().customers.create(createParams);
}

export async function ensureUserStripeCustomer(
	db: StripeCustomerOwnershipDb,
	user: StripeCustomerUser,
	options?: EnsureStripeCustomerOptions,
): Promise<string> {
	if (user.stripeCustomerId) return user.stripeCustomerId;

	const customer = await resolveOrCreateStripeCustomer(db, user, options);

	await db
		.update(users)
		.set({ stripeCustomerId: customer.id })
		.where(and(eq(users.id, user.id), isNull(users.stripeCustomerId)));

	const [persisted] = await db
		.select({ stripeCustomerId: users.stripeCustomerId })
		.from(users)
		.where(eq(users.id, user.id))
		.limit(1);

	return persisted?.stripeCustomerId ?? customer.id;
}

export async function provisionStripeCustomer(
	db: MySql2Database,
	row: typeof users.$inferSelect,
) {
	if (row.stripeCustomerId) return row;

	const customer = await resolveOrCreateStripeCustomer(db, row, {
		includeName: true,
		createIdempotencyKey: `cap-signup-${row.id}`,
	});

	const subscriptions = await stripe().subscriptions.list({
		customer: customer.id,
		status: "active",
		limit: 100,
	});

	const proSubscriptions = subscriptions.data.filter(isProSubscription);
	const inviteQuota = proSubscriptions.reduce((total, sub) => {
		return (
			total +
			sub.items.data.reduce(
				(subTotal, item) => subTotal + (item.quantity || 1),
				0,
			)
		);
	}, 0);

	const mostRecentSubscription = proSubscriptions[0];

	await db
		.update(users)
		.set({
			stripeCustomerId: customer.id,
			...(mostRecentSubscription && {
				stripeSubscriptionId: mostRecentSubscription.id,
				stripeSubscriptionStatus: proEntitlementStatus(mostRecentSubscription),
				inviteQuota: inviteQuota || 1,
			}),
		})
		.where(and(eq(users.id, row.id), isNull(users.stripeCustomerId)));

	const [updatedRow] = await db
		.select()
		.from(users)
		.where(eq(users.id, row.id))
		.limit(1);
	if (updatedRow) {
		row = updatedRow;
	}
	return row;
}
