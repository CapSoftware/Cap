import { db } from "@cap/database";
import {
	type EnsureStripeCustomerOptions,
	ensureUserStripeCustomer,
	type StripeCustomerUser,
} from "@cap/database/auth/stripe-customer";

export async function ensureStripeCustomerId(
	user: StripeCustomerUser,
	options?: EnsureStripeCustomerOptions,
): Promise<string> {
	return ensureUserStripeCustomer(db(), user, options);
}
