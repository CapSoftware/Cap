import { type CheckoutPlan, parsePromotionCode } from "@/lib/checkout/plans";

export const PRO_GIFT_TYPE = "pro_gift";

// Each gift can use two metadata fields on its payment, and Stripe allows 50.
export const MAX_PRO_GIFTS = 20;

export const isProGift = (object: {
	metadata?: Record<string, string> | null;
}): boolean => object.metadata?.type === PRO_GIFT_TYPE;

// Whoever holds one of these can collect a gift, so neither may reach
// analytics, which records full page URLs. The link also travels inside the
// sign-in page's `next` parameter, where its slashes are encoded.
const GIFT_SECRETS =
	/((?:\/|%2F)gift(?:\/|%2F))[0-9A-Za-z]{14,64}-[0-9]{1,2}-[0-9a-f]{20}|(\/gift\/sent\?session_id=)cs_(?:test|live)_[0-9A-Za-z]+/gi;

export const withoutGiftSecrets = (text: string) =>
	text.replace(
		GIFT_SECRETS,
		(_match, link?: string, order?: string) => `${link ?? order}hidden`,
	);

export const parseProGiftQuantity = (value: unknown): number | null =>
	typeof value === "number" &&
	Number.isInteger(value) &&
	value >= 1 &&
	value <= MAX_PRO_GIFTS
		? value
		: null;

export const PRO_GIFT_LENGTH: Record<CheckoutPlan, string> = {
	monthly: "1 month",
	yearly: "1 year",
};

// The only code a gift checkout takes. Gift links live on the payment, so a
// gift can be discounted but never free.
export const PRO_GIFT_OFFER = {
	code: "CHRISTMAS20",
	percentOff: 20,
	// Midnight Pacific at the end of New Year's Eve.
	endsAt: Date.parse("2027-01-01T08:00:00Z"),
} as const;

export const isProGiftOffer = (code: unknown, now = Date.now()): boolean =>
	parsePromotionCode(code) === PRO_GIFT_OFFER.code &&
	now < PRO_GIFT_OFFER.endsAt;

export type ProGiftCheckoutResult =
	| { ok: true; url: string; discounted: boolean }
	| { ok: false; reason: "rate_limited" | "unavailable" };

export type ProGiftView =
	| { status: "claimable"; plan: CheckoutPlan }
	| { status: "already_pro"; plan: CheckoutPlan }
	| { status: "paused"; plan: CheckoutPlan }
	| { status: "yours"; plan: CheckoutPlan; endsAt: number }
	| { status: "claimed"; plan: CheckoutPlan }
	| { status: "refunded" }
	| { status: "not_found" }
	| { status: "rate_limited" }
	| { status: "unavailable" };

export type ProGiftClaimResult = ProGiftView | { status: "signed_out" };

export type SentProGift = { position: number; link: string; claimed: boolean };

export type SentProGifts =
	| { status: "pending"; email: string | null }
	| { status: "refunded" }
	| {
			status: "ready";
			plan: CheckoutPlan;
			email: string | null;
			gifts: SentProGift[];
	  };
