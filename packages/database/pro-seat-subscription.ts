import type { User } from "@cap/web-domain";
import { and, asc, eq, inArray } from "drizzle-orm";
import type { db } from "./index.ts";
import { organizationMembers, organizations, users } from "./schema.ts";

type Transaction = Parameters<
	Parameters<ReturnType<typeof db>["transaction"]>[0]
>[0];

// Call after a member's Pro seat row is gone. Seats don't record who sponsored
// them, so when only manager-sponsored seats remain the current pointer stays.
// The user row lock serializes releases for one user. Locking the remaining
// seat rows instead deadlocks two orgs turning off the same user's seats. Run
// this before the transaction's first plain read: under REPEATABLE READ that
// read pins the snapshot, and a release committed while this one waited on the
// user lock would stay invisible.
export async function releaseProSeatSubscription(
	tx: Transaction,
	userId: User.UserId,
) {
	await tx
		.select({ id: users.id })
		.from(users)
		.where(eq(users.id, userId))
		.for("update");
	const remainingSeats = await tx
		.select({ stripeSubscriptionId: users.stripeSubscriptionId })
		.from(organizationMembers)
		.innerJoin(
			organizations,
			eq(organizationMembers.organizationId, organizations.id),
		)
		.innerJoin(users, eq(organizations.ownerId, users.id))
		.where(
			and(
				eq(organizationMembers.userId, userId),
				eq(organizationMembers.hasProSeat, true),
			),
		);
	const paidSeat = remainingSeats.find((seat) => seat.stripeSubscriptionId);
	if (!paidSeat && remainingSeats.length > 0) return;

	await tx
		.update(users)
		.set({
			thirdPartyStripeSubscriptionId: paidSeat?.stripeSubscriptionId ?? null,
		})
		.where(eq(users.id, userId));
}

// Batched variant for multi-member deletions: locks every user row in primary-key
// order before the first plain read so REPEATABLE READ never pins a snapshot
// before later users' locks are acquired.
export async function releaseProSeatSubscriptions(
	tx: Transaction,
	userIds: readonly User.UserId[],
) {
	const uniqueUserIds = [...new Set(userIds)].sort();
	if (uniqueUserIds.length === 0) return;

	await tx
		.select({ id: users.id })
		.from(users)
		.where(inArray(users.id, uniqueUserIds))
		.orderBy(asc(users.id))
		.for("update");

	const remainingSeats = await tx
		.select({
			userId: organizationMembers.userId,
			stripeSubscriptionId: users.stripeSubscriptionId,
		})
		.from(organizationMembers)
		.innerJoin(
			organizations,
			eq(organizationMembers.organizationId, organizations.id),
		)
		.innerJoin(users, eq(organizations.ownerId, users.id))
		.where(
			and(
				inArray(organizationMembers.userId, uniqueUserIds),
				eq(organizationMembers.hasProSeat, true),
			),
		);

	const seatsByUser = new Map<User.UserId, Array<string | null>>();
	for (const seat of remainingSeats) {
		const seats = seatsByUser.get(seat.userId);
		if (seats) seats.push(seat.stripeSubscriptionId);
		else seatsByUser.set(seat.userId, [seat.stripeSubscriptionId]);
	}

	const usersToClear: User.UserId[] = [];
	const updatesBySubscription = new Map<string, User.UserId[]>();

	for (const userId of uniqueUserIds) {
		const seats = seatsByUser.get(userId) ?? [];
		const paidSeat = seats.find((subscriptionId) => subscriptionId);
		if (!paidSeat && seats.length > 0) continue;

		if (paidSeat) {
			const targetUsers = updatesBySubscription.get(paidSeat);
			if (targetUsers) targetUsers.push(userId);
			else updatesBySubscription.set(paidSeat, [userId]);
		} else {
			usersToClear.push(userId);
		}
	}

	if (usersToClear.length > 0) {
		await tx
			.update(users)
			.set({ thirdPartyStripeSubscriptionId: null })
			.where(inArray(users.id, usersToClear));
	}

	for (const [stripeSubscriptionId, targetUsers] of updatesBySubscription) {
		await tx
			.update(users)
			.set({ thirdPartyStripeSubscriptionId: stripeSubscriptionId })
			.where(inArray(users.id, targetUsers));
	}
}
