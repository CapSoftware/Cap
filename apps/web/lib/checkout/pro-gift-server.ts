import { createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { setTimeout } from "node:timers/promises";
import { db } from "@cap/database";
import { sendEmail } from "@cap/database/emails/config";
import { ProGift } from "@cap/database/emails/pro-gift";
import { enqueueLoopsSync } from "@cap/database/loops/queue";
import { users } from "@cap/database/schema";
import { buildEnv, serverEnv } from "@cap/env";
import { stripe, userIsPro } from "@cap/utils";
import { eq } from "drizzle-orm";
import type Stripe from "stripe";
import { ensureStripeCustomerId } from "@/lib/checkout/customer";
import { hasLiveProSubscription } from "@/lib/checkout/live-subscription";
import {
	type CheckoutPlan,
	isCheckoutPlan,
	planPriceId,
} from "@/lib/checkout/plans";
import {
	isProGift,
	isProGiftOffer,
	PRO_GIFT_LENGTH,
	PRO_GIFT_TYPE,
	type ProGiftView,
	type SentProGift,
	type SentProGifts,
} from "@/lib/checkout/pro-gift";
import {
	createWithPromotion,
	findPromotionCodeId,
} from "@/lib/checkout/promotion";
import {
	type CheckoutSessionParams,
	checkoutStripe,
} from "@/lib/checkout/stripe";
import { trackServerEvent } from "@/lib/server-analytics";

const LIVE_STATUSES = new Set(["active", "trialing", "past_due"]);

const CLAIM_RECORD_CHECKS = 6;
const CLAIM_RECORD_DELAY_MS = 750;

// Resend refuses these the same way every time, so a webhook retry would only
// repeat the failure. Anything else is worth another attempt.
const PERMANENT_EMAIL_ERRORS = new Set([
	"email_not_configured",
	"validation_error",
]);

type Buyer = Parameters<typeof ensureStripeCustomerId>[0];
type Recipient = typeof users.$inferSelect;

type GiftPayment = {
	id: string;
	plan: CheckoutPlan;
	quantity: number;
	key: string;
	metadata: Stripe.Metadata;
	revoked: boolean;
};

type Gift = { payment: GiftPayment; position: number };

export const proGiftsEnabled = () =>
	buildEnv.NEXT_PUBLIC_IS_CAP === "true" &&
	Boolean(serverEnv().STRIPE_SECRET_KEY);

const environment = () =>
	serverEnv().VERCEL_ENV === "production" ? "production" : "development";

const idOf = (value: string | { id: string } | null | undefined) =>
	typeof value === "string" ? value : (value?.id ?? null);

const errorField = (error: unknown, field: "code" | "type") =>
	typeof error === "object" && error !== null && field in error
		? (error as Record<string, unknown>)[field]
		: undefined;

const missingAsNull = (error: unknown) => {
	if (errorField(error, "code") === "resource_missing") return null;
	throw error;
};

const claimField = (position: number) => `gift_${position}`;

const attemptField = (position: number) => `gift_${position}_attempt`;

const giftSecret = (key: string, position: number) =>
	createHmac("sha256", key).update(String(position)).digest("hex").slice(0, 20);

const giftCode = (payment: GiftPayment, position: number) =>
	`${payment.id.slice("pi_".length)}-${position}-${giftSecret(payment.key, position)}`;

const GIFT_CODE = /^([0-9A-Za-z]{14,64})-([1-9][0-9]?)-([0-9a-f]{20})$/;

export function parseGiftCode(code: string) {
	const match = GIFT_CODE.exec(code);
	if (!match?.[1] || !match[2] || !match[3]) return null;
	return {
		paymentIntentId: `pi_${match[1]}`,
		position: Number(match[2]),
		secret: match[3],
	};
}

function readPayment(
	paymentIntent: Stripe.PaymentIntent | null,
): GiftPayment | null {
	if (!paymentIntent || paymentIntent.status !== "succeeded") return null;
	const { type, plan, quantity, giftKey } = paymentIntent.metadata;
	const count = Number(quantity);
	if (
		type !== PRO_GIFT_TYPE ||
		!isCheckoutPlan(plan) ||
		!giftKey ||
		!Number.isInteger(count)
	) {
		return null;
	}
	const charge = paymentIntent.latest_charge;
	if (!charge || typeof charge === "string") {
		throw new Error("The gift payment was read without its charge.");
	}
	return {
		id: paymentIntent.id,
		plan,
		quantity: count,
		key: giftKey,
		metadata: paymentIntent.metadata,
		revoked: charge.refunded || charge.disputed,
	};
}

async function loadPayment(paymentIntentId: string) {
	return readPayment(
		await stripe()
			.paymentIntents.retrieve(paymentIntentId, { expand: ["latest_charge"] })
			.catch(missingAsNull),
	);
}

async function findGift(code: string): Promise<Gift | null> {
	const parsed = parseGiftCode(code);
	if (!parsed) return null;
	const payment = await loadPayment(parsed.paymentIntentId);
	if (!payment || parsed.position > payment.quantity) return null;
	const expected = Buffer.from(giftSecret(payment.key, parsed.position));
	return timingSafeEqual(expected, Buffer.from(parsed.secret))
		? { payment, position: parsed.position }
		: null;
}

async function claimedByUser(subscriptionId: string, userId: string) {
	const subscription = await stripe()
		.subscriptions.retrieve(subscriptionId)
		.catch(missingAsNull);
	return subscription?.metadata.userId === userId &&
		LIVE_STATUSES.has(subscription.status)
		? subscription
		: null;
}

async function giftPrice(
	plan: CheckoutPlan,
	preferredCurrencies: (string | null | undefined)[],
) {
	const price = await stripe().prices.retrieve(
		planPriceId(plan, environment()),
		{ expand: ["currency_options", "tiers"] },
	);
	const amountIn = (currency: string) =>
		price.currency_options?.[currency]?.unit_amount ??
		(currency === price.currency
			? (price.unit_amount ?? price.tiers?.[0]?.unit_amount)
			: null);
	for (const currency of [...preferredCurrencies, price.currency]) {
		const amount = currency ? amountIn(currency) : null;
		const product = idOf(price.product);
		if (currency && amount && product) {
			return { id: price.id, product, currency, amount };
		}
	}
	throw new Error("The Cap Pro price has no amount to gift.");
}

export async function createProGiftSession({
	plan,
	quantity,
	currency,
	buyer,
	promo,
}: {
	plan: CheckoutPlan;
	quantity: number;
	currency: string;
	buyer: Buyer | null;
	promo?: string;
}) {
	const [price, customer, offerId] = await Promise.all([
		giftPrice(plan, [currency]),
		buyer ? ensureStripeCustomerId(buyer) : null,
		isProGiftOffer(promo) ? findPromotionCodeId(promo) : null,
	]);
	const webUrl = serverEnv().WEB_URL;
	const length = PRO_GIFT_LENGTH[plan];
	const metadata = {
		type: PRO_GIFT_TYPE,
		plan,
		quantity: String(quantity),
	};

	const params: CheckoutSessionParams = {
		mode: "payment",
		line_items: [
			{
				quantity,
				price_data: {
					currency: price.currency,
					product_data: { name: `Cap Pro gift, ${length}` },
					unit_amount: price.amount,
				},
			},
		],
		// Otherwise Stripe converts to the buyer's local currency and shows a
		// different price from the pricing page.
		adaptive_pricing: { enabled: false },
		custom_text: {
			submit: {
				message:
					quantity === 1
						? "You get a link to send. You pay once, and the gift never renews."
						: "You get one link per gift. You pay once, and the gifts never renew.",
			},
		},
		...(customer ? { customer } : {}),
		success_url: `${webUrl}/gift/sent?session_id={CHECKOUT_SESSION_ID}`,
		cancel_url: `${webUrl}/pricing`,
		metadata,
		payment_intent_data: {
			description: `Cap Pro gift, ${length}`,
			metadata: { ...metadata, giftKey: randomBytes(24).toString("hex") },
		},
	};
	return createWithPromotion(offerId, (promotionCodeId) =>
		checkoutStripe().checkout.sessions.create({
			...params,
			...(promotionCodeId
				? { discounts: [{ promotion_code: promotionCodeId }] }
				: {}),
		}),
	);
}

async function viewGift(
	gift: Gift | null,
	user: Recipient | null,
): Promise<ProGiftView> {
	if (!gift) return { status: "not_found" };
	const { plan, metadata, revoked } = gift.payment;
	if (revoked) return { status: "refunded" };
	const subscriptionId = metadata[claimField(gift.position)];
	if (subscriptionId) {
		const mine = user && (await claimedByUser(subscriptionId, user.id));
		return mine
			? { status: "yours", plan, endsAt: mine.current_period_end }
			: { status: "claimed", plan };
	}
	if (user && userIsPro(user)) return { status: "already_pro", plan };
	return user?.stripeSubscriptionStatus === "paused"
		? { status: "paused", plan }
		: { status: "claimable", plan };
}

export const viewProGift = async (code: string, user: Recipient | null) =>
	viewGift(await findGift(code), user);

async function startGiftSubscription(
	{ payment, position }: Gift,
	userId: string,
	customerId: string,
	currency: string,
) {
	const [customer, pendingItems] = await Promise.all([
		stripe().customers.retrieve(customerId),
		stripe().invoiceItems.list({
			customer: customerId,
			pending: true,
			limit: 1,
		}),
	]);
	// Money already owed would be added to the gift's first invoice and turn a
	// paid gift into a charge.
	if (
		customer.deleted ||
		customer.balance > 0 ||
		pendingItems.data.length > 0
	) {
		throw new Error("The Stripe customer can't take a gift.");
	}
	// Later subscription events find the account through this, including the one
	// that ends Pro. A checkout sets it, and a gift never goes through one.
	if (customer.metadata.userId !== userId) {
		await stripe().customers.update(customerId, { metadata: { userId } });
	}
	const price = await giftPrice(payment.plan, [customer.currency, currency]);

	// The plan starts at its normal price with the gift taken off the first
	// invoice. A discount would look the same today, but seats added later would
	// bill the gifted seat again. The idempotency key lets one claim through
	// until the payment itself records who took the gift.
	const attempt = payment.metadata[attemptField(position)] ?? "0";
	return stripe().subscriptions.create(
		{
			customer: customerId,
			currency: price.currency,
			items: [{ price: price.id, quantity: 1 }],
			add_invoice_items: [
				{
					price_data: {
						currency: price.currency,
						product: price.product,
						unit_amount: -price.amount,
					},
				},
			],
			cancel_at_period_end: true,
			payment_behavior: "error_if_incomplete",
			metadata: {
				type: PRO_GIFT_TYPE,
				userId,
				giftPaymentIntentId: payment.id,
				giftPosition: String(position),
			},
		},
		{ idempotencyKey: `pro-gift-${payment.id}-${position}-${attempt}` },
	);
}

// Stripe replays the first answer for a key for at least a day, so a claim it
// refused outright would block the gift for everyone. A server error is left
// alone because the plan may still have been created.
async function allowAnotherClaim({ payment, position }: Gift, error: unknown) {
	const refused =
		errorField(error, "type") === "StripeCardError" ||
		errorField(error, "type") === "StripeInvalidRequestError";
	if (!refused) return;
	const attempt = Number(payment.metadata[attemptField(position)] ?? 0);
	await stripe().paymentIntents.update(payment.id, {
		metadata: { [attemptField(position)]: String(attempt + 1) },
	});
}

const lostClaimRace = (error: unknown) =>
	errorField(error, "type") === "StripeIdempotencyError" ||
	errorField(error, "code") === "idempotency_key_in_use";

async function givePro(
	userId: Recipient["id"],
	subscription: Stripe.Subscription,
) {
	await db()
		.update(users)
		.set({
			stripeSubscriptionId: subscription.id,
			stripeSubscriptionStatus: subscription.status,
			stripeCustomerId: idOf(subscription.customer),
			inviteQuota: 1,
		})
		.where(eq(users.id, userId));
	await enqueueLoopsSync(db(), userId);
}

export async function claimProGift(
	code: string,
	user: Recipient,
	currency: string,
): Promise<ProGiftView> {
	const gift = await findGift(code);
	const view = await viewGift(gift, user);
	if (!gift || view.status !== "claimable") return view;

	const customerId = await ensureStripeCustomerId(user);
	if (await hasLiveProSubscription(customerId)) {
		return { status: "already_pro", plan: view.plan };
	}

	let subscription: Stripe.Subscription;
	try {
		subscription = await startGiftSubscription(
			gift,
			user.id,
			customerId,
			currency,
		);
	} catch (error) {
		if (!lostClaimRace(error)) {
			await allowAnotherClaim(gift, error);
			throw error;
		}
		// Whoever won is still being recorded on the payment.
		for (let attempt = 0; attempt < CLAIM_RECORD_CHECKS; attempt++) {
			const latest = await viewProGift(code, user);
			if (latest.status !== "claimable") return latest;
			await setTimeout(CLAIM_RECORD_DELAY_MS);
		}
		throw error;
	}

	await givePro(user.id, subscription);
	// The subscription webhook records this too, so a failure here heals itself.
	await recordProGiftClaim(subscription).catch((error: unknown) => {
		console.error("Failed to record a Cap Pro gift claim:", error);
	});
	trackServerEvent(user.id, "pro_gift_claimed", { plan: view.plan });

	return {
		status: "yours",
		plan: view.plan,
		endsAt: subscription.current_period_end,
	};
}

export async function recordProGiftClaim(subscription: Stripe.Subscription) {
	const { giftPaymentIntentId, giftPosition } = subscription.metadata;
	if (!giftPaymentIntentId || !giftPosition) return;
	await stripe().paymentIntents.update(giftPaymentIntentId, {
		metadata: { [claimField(Number(giftPosition))]: subscription.id },
	});
}

const giftLinks = (payment: GiftPayment): SentProGift[] =>
	Array.from({ length: payment.quantity }, (_, index) => {
		const position = index + 1;
		return {
			position,
			link: `${serverEnv().WEB_URL}/gift/${giftCode(payment, position)}`,
			claimed: Boolean(payment.metadata[claimField(position)]),
		};
	});

export async function loadSentProGifts(
	sessionId: string,
): Promise<SentProGifts | null> {
	if (!/^cs_(test|live)_[0-9A-Za-z]{10,200}$/.test(sessionId)) return null;
	const session = await stripe()
		.checkout.sessions.retrieve(sessionId)
		.catch(missingAsNull);
	if (!session || !isProGift(session) || session.status !== "complete") {
		return null;
	}
	const email = session.customer_details?.email ?? null;
	const paymentIntentId = idOf(session.payment_intent);
	const payment =
		session.payment_status === "paid" && paymentIntentId
			? await loadPayment(paymentIntentId)
			: null;
	if (!payment) return { status: "pending", email };
	if (payment.revoked) return { status: "refunded" };
	return {
		status: "ready",
		plan: payment.plan,
		email,
		gifts: giftLinks(payment),
	};
}

export async function emailProGiftLinks(session: Stripe.Checkout.Session) {
	const sent = await loadSentProGifts(session.id);
	if (sent?.status !== "ready" || !sent.email) return;
	const result = await sendEmail({
		email: sent.email,
		subject:
			sent.gifts.length === 1
				? "Your Cap Pro gift is ready to send"
				: "Your Cap Pro gifts are ready to send",
		react: ProGift({
			email: sent.email,
			yearly: sent.plan === "yearly",
			links: sent.gifts.map((gift) => gift.link),
		}),
		fromOverride: "Cap <no-reply@auth.cap.so>",
		idempotencyKey: `pro-gift-${session.id}`,
	});
	if (result?.error && !PERMANENT_EMAIL_ERRORS.has(result.error.name)) {
		throw new Error(`Cap Pro gift email failed: ${result.error.name}`);
	}
}

const paidByRecipient = (subscription: Stripe.Subscription) =>
	subscription.current_period_start > subscription.start_date ||
	(subscription.items.data[0]?.quantity ?? 1) > 1;

// A returned payment takes the gift back: links stop working because the
// charge says so, and plans already started from them end here. A plan its
// owner has since paid into, by renewing or adding seats, is theirs to keep.
export async function revokeProGift(
	source: Pick<Stripe.Charge | Stripe.Dispute, "payment_intent">,
): Promise<void> {
	const paymentIntentId = idOf(source.payment_intent);
	if (!paymentIntentId) return;
	const payment = await loadPayment(paymentIntentId);
	if (!payment?.revoked) return;
	for (let position = 1; position <= payment.quantity; position++) {
		const subscriptionId = payment.metadata[claimField(position)];
		if (!subscriptionId) continue;
		const subscription = await stripe()
			.subscriptions.retrieve(subscriptionId)
			.catch(missingAsNull);
		if (!subscription || !LIVE_STATUSES.has(subscription.status)) continue;
		if (paidByRecipient(subscription)) {
			console.error("A returned Cap Pro gift is now a paid plan", {
				subscriptionId: subscription.id,
				paymentIntentId: payment.id,
			});
			continue;
		}
		await stripe().subscriptions.cancel(subscription.id);
	}
}
