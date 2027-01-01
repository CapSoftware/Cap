import { isCrossSiteCookieWrite } from "@cap/database/auth/request-site";
import { getCurrentUser } from "@cap/database/auth/session";
import { serverEnv } from "@cap/env";
import { stripe } from "@cap/utils";
import { type NextRequest, NextResponse } from "next/server";
import { ensureStripeCustomerId } from "@/lib/checkout/customer";

export async function POST(request: NextRequest) {
	const user = isCrossSiteCookieWrite(request) ? null : await getCurrentUser();

	if (!user) {
		console.error("User not found");

		return Response.json({ error: true }, { status: 401 });
	}

	const customerId = await ensureStripeCustomerId(user);

	const { url } = await stripe().billingPortal.sessions.create({
		customer: customerId,
		return_url: `${serverEnv().WEB_URL}/dashboard/settings/organization`,
	});
	return NextResponse.json(url);
}
