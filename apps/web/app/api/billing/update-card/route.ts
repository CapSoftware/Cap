import { getCurrentUser } from "@cap/database/auth/session";
import { serverEnv } from "@cap/env";
import { stripe } from "@cap/utils";
import { type NextRequest, NextResponse } from "next/server";
import {
	BILLING_PATH,
	paymentRecoveryEnabled,
	recordCardFixClick,
	UPDATE_CARD_PATH,
} from "@/lib/billing/payment-recovery";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";

export const dynamic = "force-dynamic";

const SOURCES = new Set(["first", "reminder", "final", "banner"]);

export async function GET(request: NextRequest) {
	const webUrl = serverEnv().WEB_URL;
	const billing = NextResponse.redirect(`${webUrl}${BILLING_PATH}`, 303);
	if (!paymentRecoveryEnabled()) return billing;

	const from = request.nextUrl.searchParams.get("from") ?? "";
	const source = SOURCES.has(from) ? from : "other";

	const user = await getCurrentUser();
	if (!user) {
		const next = `${UPDATE_CARD_PATH}?${new URLSearchParams({ from: source })}`;
		return NextResponse.redirect(
			`${webUrl}/login?${new URLSearchParams({ next })}`,
			303,
		);
	}
	if (!user.stripeCustomerId) return billing;
	if (await isRateLimited(RATE_LIMIT_IDS.CARD_UPDATE, { key: user.id })) {
		return billing;
	}

	await recordCardFixClick(user.id, source, new Date()).catch((error) => {
		console.error("Failed to record card update click", {
			error: error instanceof Error ? error.message : String(error),
		});
	});

	const session = await stripe().billingPortal.sessions.create({
		customer: user.stripeCustomerId,
		return_url: `${webUrl}${BILLING_PATH}`,
		flow_data: {
			type: "payment_method_update",
			after_completion: {
				type: "redirect",
				redirect: { return_url: `${webUrl}${UPDATE_CARD_PATH}/complete` },
			},
		},
	});
	return NextResponse.redirect(session.url, 303);
}
