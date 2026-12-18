import { db } from "@cap/database";
import { developerCreditAccounts } from "@cap/database/schema";
import type { User } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { ensureStripeCustomerId } from "@/lib/checkout/customer";

export async function ensureDeveloperStripeCustomer({
	user,
	account,
}: {
	user: { id: User.UserId; email: string; stripeCustomerId: string | null };
	account: { id: string; stripeCustomerId: string | null };
}) {
	const existingId = account.stripeCustomerId ?? user.stripeCustomerId;
	if (existingId) return existingId;

	const customerId = await ensureStripeCustomerId(user);

	await db()
		.update(developerCreditAccounts)
		.set({ stripeCustomerId: customerId })
		.where(eq(developerCreditAccounts.id, account.id));

	return customerId;
}
