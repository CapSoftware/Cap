import { db } from "@cap/database";
import { organizationMembers, users } from "@cap/database/schema";
import { userIsPro } from "@cap/utils";
import { and, eq } from "drizzle-orm";
import { hasLiveProSubscription } from "@/lib/checkout/live-subscription";

export const normalizeCheckoutEmail = (email: string) =>
	email.trim().toLowerCase();

// Whether an email already belongs to a Cap account on a paid plan, so a
// signed-out checkout for it would start a second subscription.
export async function emailHasPaidCapPlan(email: string): Promise<boolean> {
	const [user] = await db()
		.select({
			id: users.id,
			stripeCustomerId: users.stripeCustomerId,
			stripeSubscriptionStatus: users.stripeSubscriptionStatus,
			thirdPartyStripeSubscriptionId: users.thirdPartyStripeSubscriptionId,
		})
		.from(users)
		.where(eq(users.email, normalizeCheckoutEmail(email)))
		.limit(1);
	if (!user) return false;
	if (userIsPro(user)) return true;

	const [seat] = await db()
		.select({ id: organizationMembers.id })
		.from(organizationMembers)
		.where(
			and(
				eq(organizationMembers.userId, user.id),
				eq(organizationMembers.hasProSeat, true),
			),
		)
		.limit(1);
	if (seat) return true;

	return user.stripeCustomerId
		? hasLiveProSubscription(user.stripeCustomerId)
		: false;
}
