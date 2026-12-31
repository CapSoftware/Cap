"use server";

import { getCurrentUser } from "@cap/database/auth/session";
import { serverEnv } from "@cap/env";
import { stripe } from "@cap/utils";
import { ensureStripeCustomerId } from "@/lib/checkout/customer";

export async function manageBilling() {
	const user = await getCurrentUser();

	if (!user) {
		throw new Error("Unauthorized");
	}

	const customerId = await ensureStripeCustomerId(user);

	const { url } = await stripe().billingPortal.sessions.create({
		customer: customerId,
		return_url: `${serverEnv().WEB_URL}/dashboard/settings/organization/billing`,
	});

	return url;
}
