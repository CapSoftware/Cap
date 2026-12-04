"use server";

import { timingSafeEqual } from "node:crypto";
import { getCurrentUser } from "@cap/database/auth/session";
import { DUB_CLICK_ID_COOKIE } from "@cap/database/referrals";
import { serverEnv } from "@cap/env";
import { userIsPro } from "@cap/utils";
import { cookies, headers } from "next/headers";
import { ensureStripeCustomerId } from "@/lib/checkout/customer";
import {
	syncCustomerUsEin,
	US_EIN_METADATA_KEY,
} from "@/lib/checkout/customer-us-ein";
import { customCheckoutEnabled } from "@/lib/checkout/enabled";
import { hasLiveProSubscription } from "@/lib/checkout/live-subscription";
import {
	CHECKOUT_PLANS,
	type CheckoutEnvironment,
	type CheckoutPlan,
	isCheckoutPlan,
	isYearlyOnlyPromotion,
	parseCheckoutSeats,
	pickCheckoutCurrency,
	planForPriceId,
	planPriceId,
	sessionIdFromClientSecret,
} from "@/lib/checkout/plans";
import {
	createWithReferralDiscount,
	guestReferralParams,
	referralDiscountForCheckout,
	referralDiscountMetadata,
	referralDiscountParams,
} from "@/lib/checkout/referral";
import {
	CHECKOUT_SOURCE_METADATA_KEY,
	parseCheckoutSource,
} from "@/lib/checkout/source";
import { checkoutStripe } from "@/lib/checkout/stripe";
import { formatUsEin } from "@/lib/checkout/us-ein";
import { MAX_CHECKOUT_QUANTITY } from "@/lib/checkout-quantity";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import { trackServerEvent } from "@/lib/server-analytics";
import { visitorCountry } from "@/lib/visitor-country";
import { currencyForCountry } from "@/utils/currency";

const INTEGRATION_IDENTIFIER = "cap_pro_checkout_rqmvbkzt";
const PRICE_CURRENCY_TTL_MS = 10 * 60 * 1000;

export type CreateCheckoutResult =
	| { ok: true; clientSecret: string }
	| {
			ok: false;
			reason: "already_pro" | "rate_limited" | "unavailable";
	  };

export type UpdateCheckoutResult = { ok: true } | { ok: false };

const checkoutEnvironment = (): CheckoutEnvironment =>
	serverEnv().VERCEL_ENV === "production" ? "production" : "development";

let priceCurrencies:
	| { expiresAt: number; byPlan: Map<CheckoutPlan, Set<string>> }
	| undefined;

async function planCurrencies(environment: CheckoutEnvironment) {
	if (priceCurrencies && priceCurrencies.expiresAt > Date.now()) {
		return priceCurrencies.byPlan;
	}

	const byPlan = new Map<CheckoutPlan, Set<string>>();
	await Promise.all(
		CHECKOUT_PLANS.map(async (plan) => {
			const price = await checkoutStripe().prices.retrieve(
				planPriceId(plan, environment),
				{ expand: ["currency_options"] },
			);
			byPlan.set(
				plan,
				new Set([price.currency, ...Object.keys(price.currency_options ?? {})]),
			);
		}),
	);
	priceCurrencies = { expiresAt: Date.now() + PRICE_CURRENCY_TTL_MS, byPlan };
	return byPlan;
}

export async function createProCheckout(input: {
	plan: string;
	seats: number;
	onboarding: boolean;
	source?: string | null;
}): Promise<CreateCheckoutResult> {
	if (!customCheckoutEnabled()) return { ok: false, reason: "unavailable" };

	const plan: CheckoutPlan = isCheckoutPlan(input.plan)
		? input.plan
		: "monthly";
	const seats = parseCheckoutSeats(input.seats);
	const onboarding = input.onboarding === true;
	const source = parseCheckoutSource(input.source);
	const environment = checkoutEnvironment();
	const requestHeaders = await headers();
	const referralClickId = (await cookies()).get(DUB_CLICK_ID_COOKIE)?.value;
	const user = await getCurrentUser();

	if (user && userIsPro(user)) return { ok: false, reason: "already_pro" };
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
		const customerLookup = user
			? ensureStripeCustomerId(user)
			: Promise.resolve(null);
		const [customerId, alreadySubscribed, currencies, referralDiscount] =
			await Promise.all([
				customerLookup,
				customerLookup.then((id) => (id ? hasLiveProSubscription(id) : false)),
				planCurrencies(environment),
				user
					? referralDiscountForCheckout(user, referralClickId)
					: Promise.resolve(null),
			]);
		if (alreadySubscribed) return { ok: false, reason: "already_pro" };

		const currency = pickCheckoutCurrency(
			currencyForCountry(
				visitorCountry(requestHeaders.get("x-vercel-ip-country")),
			),
			CHECKOUT_PLANS.map((p) => currencies.get(p) ?? new Set<string>()),
		);

		const session = await createWithReferralDiscount(
			referralDiscount,
			(discount) =>
				checkoutStripe().checkout.sessions.create({
					mode: "subscription",
					ui_mode: "elements",
					line_items: [
						{
							price: planPriceId(plan, environment),
							quantity: seats,
							adjustable_quantity: {
								enabled: true,
								minimum: 1,
								maximum: MAX_CHECKOUT_QUANTITY,
							},
						},
					],
					currency,
					return_url: `${serverEnv().WEB_URL}/checkout/complete?session_id={CHECKOUT_SESSION_ID}`,
					...referralDiscountParams(discount),
					...(user ? {} : guestReferralParams(referralClickId)),
					billing_address_collection: "auto",
					name_collection: { business: { enabled: true, optional: true } },
					tax_id_collection: { enabled: true },
					integration_identifier: INTEGRATION_IDENTIFIER,
					// Newer API versions default subscriptions to flexible billing, which
					// the 2023-10-16 seat management (upcoming invoice previews) rejects.
					subscription_data: { billing_mode: { type: "classic" } },
					...(customerId
						? {
								customer: customerId,
								customer_update: { name: "auto", address: "auto" },
							}
						: {}),
					metadata: {
						platform: "web",
						checkoutUi: "elements",
						isOnBoarding: onboarding ? "true" : "false",
						...(user ? { dubCustomerId: user.id } : { guestCheckout: "true" }),
						...(source ? { [CHECKOUT_SOURCE_METADATA_KEY]: source } : {}),
						...referralDiscountMetadata(discount),
					},
				}),
		);

		if (!session.client_secret) {
			console.error("Checkout session created without a client secret", {
				sessionId: session.id,
			});
			return { ok: false, reason: "unavailable" };
		}

		trackServerEvent(
			user ? user.id : `guest-${session.id}`,
			user ? "checkout_started" : "guest_checkout_started",
			{
				price_id: planPriceId(plan, environment),
				quantity: seats,
				platform: "web",
				checkout_ui: "elements",
				currency,
				session_id: session.id,
				...(source ? { checkout_source: source } : {}),
			},
		);

		return { ok: true, clientSecret: session.client_secret };
	} catch (error) {
		console.error("Failed to create Cap Pro checkout session:", error);
		return { ok: false, reason: "unavailable" };
	}
}

const secretsMatch = (a: string, b: string) => {
	const left = Buffer.from(a);
	const right = Buffer.from(b);
	return left.length === right.length && timingSafeEqual(left, right);
};

export async function changeProCheckoutPlan(input: {
	clientSecret: string;
	plan: string;
}): Promise<UpdateCheckoutResult> {
	if (!customCheckoutEnabled() || !isCheckoutPlan(input.plan)) {
		return { ok: false };
	}
	const sessionId =
		typeof input.clientSecret === "string"
			? sessionIdFromClientSecret(input.clientSecret)
			: null;
	if (!sessionId) return { ok: false };

	const environment = checkoutEnvironment();

	try {
		const session = await checkoutStripe().checkout.sessions.retrieve(
			sessionId,
			{ expand: ["line_items", "discounts.promotion_code"] },
		);
		const lineItem = session.line_items?.data[0];
		const yearlyOnlyCode = session.discounts?.some(
			(discount) =>
				typeof discount.promotion_code === "object" &&
				isYearlyOnlyPromotion(discount.promotion_code?.code),
		);

		// The client secret is the only credential a guest holds for their
		// session, so it is what authorizes changing the plan on it.
		if (
			!session.client_secret ||
			!secretsMatch(session.client_secret, input.clientSecret) ||
			session.status !== "open" ||
			session.metadata?.checkoutUi !== "elements" ||
			session.line_items?.data.length !== 1 ||
			!lineItem ||
			!planForPriceId(lineItem.price?.id, environment) ||
			(yearlyOnlyCode && input.plan !== "yearly")
		) {
			return { ok: false };
		}

		await checkoutStripe().checkout.sessions.update(sessionId, {
			line_items: [
				{
					id: lineItem.id,
					price: planPriceId(input.plan, environment),
					quantity: lineItem.quantity ?? 1,
				},
			],
		});

		return { ok: true };
	} catch (error) {
		console.error("Failed to change Cap Pro checkout plan:", error);
		return { ok: false };
	}
}

// Stripe's checkout tax ID collection has no US type (updateTaxIdInfo with
// us_ein never settles), so the EIN rides on the session and is attached to
// the customer directly: now when the session already has one, so the first
// invoice carries it, otherwise by the checkout.session.completed webhook.
export async function setProCheckoutUsEin(input: {
	clientSecret: string;
	ein: string;
}): Promise<UpdateCheckoutResult> {
	if (!customCheckoutEnabled() || typeof input.ein !== "string") {
		return { ok: false };
	}
	const ein = input.ein.trim() ? formatUsEin(input.ein) : null;
	if (input.ein.trim() && !ein) return { ok: false };
	const sessionId =
		typeof input.clientSecret === "string"
			? sessionIdFromClientSecret(input.clientSecret)
			: null;
	if (!sessionId) return { ok: false };

	try {
		const session =
			await checkoutStripe().checkout.sessions.retrieve(sessionId);
		if (
			!session.client_secret ||
			!secretsMatch(session.client_secret, input.clientSecret) ||
			session.status !== "open" ||
			session.metadata?.checkoutUi !== "elements"
		) {
			return { ok: false };
		}

		const previous = session.metadata?.[US_EIN_METADATA_KEY] || null;
		if (previous !== ein) {
			await checkoutStripe().checkout.sessions.update(sessionId, {
				metadata: { [US_EIN_METADATA_KEY]: ein ?? "" },
			});
		}
		const customerId =
			typeof session.customer === "string"
				? session.customer
				: session.customer?.id;
		if (customerId) await syncCustomerUsEin(customerId, ein, previous);

		return { ok: true };
	} catch (error) {
		console.error("Failed to set Cap Pro checkout EIN:", error);
		return { ok: false };
	}
}
