"use server";

import { randomUUID } from "node:crypto";
import { getCurrentUser } from "@cap/database/auth/session";
import { headers } from "next/headers";
import { isCheckoutPlan } from "@/lib/checkout/plans";
import {
	type ProGiftCheckoutResult,
	type ProGiftClaimResult,
	parseProGiftQuantity,
} from "@/lib/checkout/pro-gift";
import {
	claimProGift,
	createProGiftSession,
	proGiftsEnabled,
} from "@/lib/checkout/pro-gift-server";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { trackServerEvent } from "@/lib/server-analytics";
import { visitorCountry } from "@/lib/visitor-country";
import { currencyForCountry } from "@/utils/currency";

const visitorCurrency = (requestHeaders: Headers) =>
	currencyForCountry(visitorCountry(requestHeaders.get("x-vercel-ip-country")));

export async function startProGiftCheckout(input: {
	plan: string;
	quantity: number;
	promo?: string;
}): Promise<ProGiftCheckoutResult> {
	const quantity = parseProGiftQuantity(input.quantity);
	if (!proGiftsEnabled() || !isCheckoutPlan(input.plan) || !quantity) {
		return { ok: false, reason: "unavailable" };
	}
	const requestHeaders = await headers();
	const user = await getCurrentUser();
	if (
		await (user
			? isRateLimited(RATE_LIMIT_IDS.CHECKOUT, { key: `checkout:${user.id}` })
			: isRateLimited(RATE_LIMIT_IDS.GUEST_CHECKOUT, {
					headers: requestHeaders,
				}))
	) {
		return { ok: false, reason: "rate_limited" };
	}

	try {
		const session = await createProGiftSession({
			plan: input.plan,
			quantity,
			currency: visitorCurrency(requestHeaders),
			buyer: user,
			promo: input.promo,
		});
		if (!session.url) return { ok: false, reason: "unavailable" };
		const discounted = (session.total_details?.amount_discount ?? 0) > 0;
		trackServerEvent(
			user ? user.id : `guest-${randomUUID()}`,
			"pro_gift_checkout_started",
			{ plan: input.plan, quantity, discounted },
		);
		return { ok: true, url: session.url, discounted };
	} catch (error) {
		console.error("Failed to start a Cap Pro gift checkout:", error);
		return { ok: false, reason: "unavailable" };
	}
}

export async function acceptProGift(code: string): Promise<ProGiftClaimResult> {
	if (!proGiftsEnabled() || typeof code !== "string") {
		return { status: "unavailable" };
	}
	const user = await getCurrentUser();
	if (!user) return { status: "signed_out" };
	if (
		await isRateLimited(RATE_LIMIT_IDS.PRO_GIFT, { key: `claim:${user.id}` })
	) {
		return { status: "rate_limited" };
	}

	try {
		return await claimProGift(code, user, visitorCurrency(await headers()));
	} catch (error) {
		console.error("Failed to claim a Cap Pro gift:", error);
		return { status: "unavailable" };
	}
}
