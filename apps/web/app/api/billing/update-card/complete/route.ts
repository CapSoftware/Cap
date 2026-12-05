import { getCurrentUser } from "@cap/database/auth/session";
import { serverEnv } from "@cap/env";
import { NextResponse } from "next/server";
import {
	BILLING_PATH,
	completeCardFix,
	paymentRecoveryEnabled,
	UPDATE_CARD_PATH,
} from "@/lib/billing/payment-recovery";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";

export const dynamic = "force-dynamic";

export async function GET() {
	const webUrl = serverEnv().WEB_URL;
	if (!paymentRecoveryEnabled()) {
		return NextResponse.redirect(`${webUrl}${BILLING_PATH}`, 303);
	}

	const user = await getCurrentUser();
	if (!user) {
		const next = `${UPDATE_CARD_PATH}/complete`;
		return NextResponse.redirect(
			`${webUrl}/login?${new URLSearchParams({ next })}`,
			303,
		);
	}
	if (await isRateLimited(RATE_LIMIT_IDS.CARD_UPDATE, { key: user.id })) {
		return NextResponse.redirect(`${webUrl}${BILLING_PATH}`, 303);
	}

	const result = await completeCardFix(user, new Date()).catch((error) => {
		console.error("Card update follow-up failed", {
			error: error instanceof Error ? error.message : String(error),
		});
		return "saved" as const;
	});
	return NextResponse.redirect(
		`${webUrl}${BILLING_PATH}?${new URLSearchParams({ card: result })}`,
		303,
	);
}
