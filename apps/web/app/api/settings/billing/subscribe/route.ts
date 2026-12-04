import { isCrossSiteCookieWrite } from "@cap/database/auth/request-site";
import { getCurrentUser } from "@cap/database/auth/session";
import { DUB_CLICK_ID_COOKIE } from "@cap/database/referrals";
import { serverEnv } from "@cap/env";
import { isValidStripePlanPriceId, stripe, userIsPro } from "@cap/utils";
import type { NextRequest } from "next/server";
import { ensureStripeCustomerId } from "@/lib/checkout/customer";
import { customCheckoutEnabled } from "@/lib/checkout/enabled";
import { hasLiveProSubscription } from "@/lib/checkout/live-subscription";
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
import {
	createWithReferralDiscount,
	referralDiscountForCheckout,
	referralDiscountMetadata,
	referralDiscountParams,
} from "@/lib/checkout/referral";
import {
	CHECKOUT_SOURCE_METADATA_KEY,
	parseCheckoutSource,
} from "@/lib/checkout/source";
import { parseCheckoutQuantity } from "@/lib/checkout-quantity";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { trackServerEvent } from "@/lib/server-analytics";

export async function POST(request: NextRequest) {
	const user = isCrossSiteCookieWrite(request) ? null : await getCurrentUser();
	const { priceId, quantity, isOnBoarding, hosted, promo, source } =
		await request.json();
	const checkoutSource = parseCheckoutSource(source);

	const environment =
		serverEnv().VERCEL_ENV === "production" ? "production" : "development";

	if (
		!priceId ||
		typeof priceId !== "string" ||
		!isValidStripePlanPriceId(priceId, environment)
	) {
		console.error("Invalid or missing priceId");
		return Response.json(
			{ error: true, message: "Invalid priceId" },
			{ status: 400 },
		);
	}

	const safeQuantity = parseCheckoutQuantity(quantity);
	if (safeQuantity === null) {
		console.error("Invalid quantity");
		return Response.json(
			{ error: true, message: "Invalid quantity" },
			{ status: 400 },
		);
	}

	if (!user) {
		console.error("User not found");
		return Response.json({ error: true, auth: false }, { status: 401 });
	}

	const plan = planForPriceId(priceId, environment);
	const inAppCheckout = plan && hosted !== true && customCheckoutEnabled();

	if (userIsPro(user)) {
		if (plan && inAppCheckout) {
			return Response.json(
				{ url: checkoutPath({ plan, seats: safeQuantity, promo }) },
				{ status: 200 },
			);
		}
		console.error("User already has pro plan");
		return Response.json({ error: true, subscription: true }, { status: 400 });
	}

	if (plan && inAppCheckout) {
		return Response.json(
			{
				url: checkoutPath({
					plan,
					seats: safeQuantity,
					onboarding: Boolean(isOnBoarding),
					promo,
				}),
			},
			{ status: 200 },
		);
	}

	if (
		await isRateLimited(RATE_LIMIT_IDS.CHECKOUT, {
			key: `checkout:${user.id}`,
		})
	) {
		return Response.json(
			{ error: true, message: "Too many checkout attempts" },
			{ status: 429 },
		);
	}

	try {
		const customerLookup = ensureStripeCustomerId(user);
		const [customerId, alreadySubscribed, referralDiscount, promotionCodeId] =
			await Promise.all([
				customerLookup,
				customerLookup.then(hasLiveProSubscription),
				referralDiscountForCheckout(
					user,
					request.cookies.get(DUB_CLICK_ID_COOKIE)?.value,
				),
				findPromotionCodeId(promotionForPlan(plan, promo)),
			]);
		if (alreadySubscribed) {
			return Response.json(
				{ error: true, subscription: true },
				{ status: 400 },
			);
		}

		// A partner referral coupon wins: Stripe applies one discount here.
		const checkoutSession = await createWithReferralDiscount(
			referralDiscount,
			(discount) =>
				createWithPromotion(discount ? null : promotionCodeId, (code) =>
					stripe().checkout.sessions.create({
						customer: customerId,
						line_items: [{ price: priceId, quantity: safeQuantity }],
						mode: "subscription",
						success_url: isOnBoarding
							? `${serverEnv().WEB_URL}/dashboard/settings/organization?upgrade=true&session_id={CHECKOUT_SESSION_ID}`
							: `${serverEnv().WEB_URL}/dashboard/caps?upgrade=true&session_id={CHECKOUT_SESSION_ID}`,
						cancel_url: isOnBoarding
							? `${serverEnv().WEB_URL}/onboarding`
							: `${serverEnv().WEB_URL}/pricing`,
						...(discount
							? referralDiscountParams(discount)
							: promotionParams(code)),
						metadata: {
							platform: "web",
							dubCustomerId: user.id,
							isOnBoarding: isOnBoarding ? "true" : "false",
							...(checkoutSource
								? { [CHECKOUT_SOURCE_METADATA_KEY]: checkoutSource }
								: {}),
							...referralDiscountMetadata(discount),
						},
					}),
				),
		);

		if (checkoutSession.url) {
			trackServerEvent(user.id, "checkout_started", {
				price_id: priceId,
				quantity: safeQuantity,
				platform: "web",
				...(checkoutSource ? { checkout_source: checkoutSource } : {}),
			});

			return Response.json({ url: checkoutSession.url }, { status: 200 });
		}

		console.error("Checkout session created but no URL returned");
		return Response.json({ error: true }, { status: 400 });
	} catch (error) {
		console.error("Error creating checkout session:", error);
		return Response.json({ error: true }, { status: 500 });
	}
}
