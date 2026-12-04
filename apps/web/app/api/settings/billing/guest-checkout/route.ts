import { DUB_CLICK_ID_COOKIE } from "@cap/database/referrals";
import { serverEnv } from "@cap/env";
import { isValidStripePlanPriceId, stripe } from "@cap/utils";
import type { NextRequest } from "next/server";
import { customCheckoutEnabled } from "@/lib/checkout/enabled";
import {
	checkoutPath,
	planForPriceId,
	promotionForPlan,
} from "@/lib/checkout/plans";
import {
	createWithPromotion,
	findPromotionCodeId,
	promotionParams,
} from "@/lib/checkout/promotion";
import { guestReferralParams } from "@/lib/checkout/referral";
import {
	CHECKOUT_SOURCE_METADATA_KEY,
	parseCheckoutSource,
} from "@/lib/checkout/source";
import { parseCheckoutQuantity } from "@/lib/checkout-quantity";
import { getCheckoutRedirectUrls } from "@/lib/mobile-checkout";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { trackServerEvent } from "@/lib/server-analytics";

export async function POST(request: NextRequest) {
	console.log("Starting guest checkout process");
	const { priceId, quantity, platform, hosted, promo, source } =
		await request.json();
	const checkoutSource = parseCheckoutSource(source);
	const checkoutPlatform = platform === "mobile" ? "mobile" : "web";

	console.log("Received guest checkout request:", { priceId, quantity });

	const environment =
		serverEnv().VERCEL_ENV === "production" ? "production" : "development";

	if (
		!priceId ||
		typeof priceId !== "string" ||
		!isValidStripePlanPriceId(priceId, environment)
	) {
		console.error("Invalid or missing priceId");
		return Response.json({ error: "Invalid priceId" }, { status: 400 });
	}

	const safeQuantity = parseCheckoutQuantity(quantity);
	if (safeQuantity === null) {
		console.error("Invalid quantity");
		return Response.json({ error: "Invalid quantity" }, { status: 400 });
	}

	const plan = planForPriceId(priceId, environment);
	if (
		checkoutPlatform === "web" &&
		plan &&
		hosted !== true &&
		customCheckoutEnabled()
	) {
		return Response.json(
			{ url: checkoutPath({ plan, seats: safeQuantity, promo }) },
			{ status: 200 },
		);
	}

	if (
		await isRateLimited(RATE_LIMIT_IDS.GUEST_CHECKOUT, {
			headers: request.headers,
		})
	) {
		return Response.json(
			{ error: "Too many checkout attempts" },
			{ status: 429 },
		);
	}

	try {
		console.log("Creating guest checkout session");
		const redirects = getCheckoutRedirectUrls(
			checkoutPlatform,
			serverEnv().WEB_URL,
		);
		const checkoutSession = await createWithPromotion(
			await findPromotionCodeId(promotionForPlan(plan, promo)),
			(promotionCodeId) =>
				stripe().checkout.sessions.create({
					line_items: [{ price: priceId, quantity: safeQuantity }],
					mode: "subscription",
					success_url: redirects.successUrl,
					cancel_url: redirects.cancelUrl,
					...promotionParams(promotionCodeId),
					...guestReferralParams(
						request.cookies.get(DUB_CLICK_ID_COOKIE)?.value,
					),
					metadata: {
						platform: checkoutPlatform,
						guestCheckout: "true",
						...(checkoutSource
							? { [CHECKOUT_SOURCE_METADATA_KEY]: checkoutSource }
							: {}),
					},
				}),
		);

		if (checkoutSession.url) {
			console.log("Successfully created guest checkout session");

			trackServerEvent(
				`guest-${checkoutSession.id}`,
				"guest_checkout_started",
				{
					price_id: priceId,
					quantity: safeQuantity,
					platform: checkoutPlatform,
					session_id: checkoutSession.id,
					...(checkoutSource ? { checkout_source: checkoutSource } : {}),
				},
			);

			return Response.json({ url: checkoutSession.url }, { status: 200 });
		}

		console.error("Checkout session created but no URL returned");
		return Response.json(
			{ error: "Failed to create checkout session" },
			{ status: 400 },
		);
	} catch (error) {
		console.error("Error creating guest checkout session:", error);
		return Response.json({ error: "Internal server error" }, { status: 500 });
	}
}
