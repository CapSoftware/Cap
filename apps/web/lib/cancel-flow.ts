import type Stripe from "stripe";

export const CANCEL_REASONS = [
	"unused",
	"too_expensive",
	"broken",
	"switching",
	"other",
] as const;

export type CancelReason = (typeof CANCEL_REASONS)[number];

export const isCancelReason = (value: unknown): value is CancelReason =>
	typeof value === "string" &&
	(CANCEL_REASONS as readonly string[]).includes(value);

export const PAUSE_MONTHS = [1, 2, 3] as const;
export type PauseMonths = (typeof PAUSE_MONTHS)[number];

export const isPauseMonths = (value: unknown): value is PauseMonths =>
	typeof value === "number" &&
	(PAUSE_MONTHS as readonly number[]).includes(value);

export const CANCEL_COMMENT_MAX_LENGTH = 500;
export const HELP_MESSAGE_MAX_LENGTH = 2000;

export const RETENTION_PERCENT_OFF = 30;

// The offer stays open for the sitting it was first shown in, so going back
// to change the answer does not lose it, but it is never shown again after.
export const DISCOUNT_OFFER_WINDOW_MS = 24 * 60 * 60 * 1000;

export const DISCOUNT_CLAIM_STALE_MS = 5 * 60 * 1000;

export function discountOfferOpen(
	record: {
		discountOfferedAt: Date | null;
		discountClaimedAt: Date | null;
		discountRedeemedAt: Date | null;
	} | null,
	now = Date.now(),
) {
	if (!record?.discountOfferedAt) return true;
	if (record.discountRedeemedAt) return false;
	if (record.discountClaimedAt) {
		return now - record.discountClaimedAt.getTime() >= DISCOUNT_CLAIM_STALE_MS;
	}
	return now - record.discountOfferedAt.getTime() < DISCOUNT_OFFER_WINDOW_MS;
}

export const RETENTION_COUPONS = {
	month: {
		id: "cap-retention-30-3-months",
		name: "30% off for 3 months",
		duration: "repeating",
		duration_in_months: 3,
	},
	year: {
		id: "cap-retention-30-next-year",
		name: "30% off the next year",
		duration: "once",
	},
} as const satisfies Record<
	"month" | "year",
	{
		id: string;
		name: string;
		duration: Stripe.CouponCreateParams.Duration;
		duration_in_months?: number;
	}
>;

export const isRetentionCoupon = (couponId: string | null | undefined) =>
	couponId === RETENTION_COUPONS.month.id ||
	couponId === RETENTION_COUPONS.year.id;

export const CANCELLATION_FEEDBACK: Record<
	CancelReason,
	Stripe.SubscriptionUpdateParams.CancellationDetails.Feedback
> = {
	unused: "unused",
	too_expensive: "too_expensive",
	broken: "low_quality",
	switching: "switched_service",
	other: "other",
};

export type CancelOffer = {
	pause: boolean;
	discount: boolean;
	yearly: boolean;
	help: boolean;
	tool: boolean;
};

export type RetentionEligibility = {
	interval: "month" | "year";
	canPause: boolean;
	canDiscount: boolean;
	canSwitchToYearly: boolean;
};

type EligibilitySubscription = Pick<
	Stripe.Subscription,
	| "status"
	| "cancel_at_period_end"
	| "pause_collection"
	| "discount"
	| "schedule"
	| "collection_method"
> & {
	items: {
		data: {
			quantity?: number | null;
			price: {
				id: string;
				recurring?: { interval: string } | null;
			};
		}[];
	};
};

const DAY_SECONDS = 24 * 60 * 60;

// A plan whose renewal payment failed ends at once instead of at period end,
// so the customer is never asked for a card to leave and keeps no Pro time
// they did not pay for. Stripe stops retrying the renewal invoice after the
// cancel but leaves it open and payable, so it is voided as well.
export const cancelsImmediately = (
	subscription: Pick<Stripe.Subscription, "status">,
) => subscription.status === "past_due" || subscription.status === "unpaid";

export function cancelFlowOpen(subscription: EligibilitySubscription) {
	if (cancelsImmediately(subscription)) return true;
	return (
		(subscription.status === "active" || subscription.status === "trialing") &&
		!subscription.cancel_at_period_end &&
		!subscription.pause_collection
	);
}

export function retentionEligibility(
	subscription: EligibilitySubscription,
	context: {
		monthlyPriceId: string;
		discountUsed: boolean;
		customerHasDiscount: boolean;
		otherSeatHolders: boolean;
	},
): RetentionEligibility {
	const item =
		subscription.items.data.length === 1 ? subscription.items.data[0] : null;
	const interval =
		item?.price.recurring?.interval === "year" ? "year" : "month";
	const plain =
		Boolean(item) &&
		subscription.status === "active" &&
		!subscription.pause_collection &&
		!subscription.schedule &&
		subscription.collection_method === "charge_automatically";
	const staying = plain && !subscription.cancel_at_period_end;

	return {
		interval,
		canPause:
			staying &&
			interval === "month" &&
			(item?.quantity ?? 1) === 1 &&
			!context.otherSeatHolders,
		canDiscount:
			plain &&
			!subscription.discount &&
			!context.customerHasDiscount &&
			!context.discountUsed,
		canSwitchToYearly: staying && item?.price.id === context.monthlyPriceId,
	};
}

export function offerFor(
	reason: CancelReason,
	eligibility: Pick<
		RetentionEligibility,
		"canPause" | "canDiscount" | "canSwitchToYearly"
	>,
): CancelOffer {
	const discount = eligibility.canDiscount;
	switch (reason) {
		case "unused":
			return {
				pause: eligibility.canPause,
				discount,
				yearly: false,
				help: false,
				tool: false,
			};
		case "too_expensive":
			return {
				pause: false,
				discount,
				yearly: eligibility.canSwitchToYearly,
				help: false,
				tool: false,
			};
		case "broken":
			return { pause: false, discount, yearly: false, help: true, tool: false };
		case "switching":
			return { pause: false, discount, yearly: false, help: false, tool: true };
		case "other":
			return {
				pause: false,
				discount: false,
				yearly: false,
				help: false,
				tool: false,
			};
	}
}

export function addUtcMonths(seconds: number, months: number) {
	const date = new Date(seconds * 1000);
	const day = date.getUTCDate();
	const target = new Date(
		Date.UTC(
			date.getUTCFullYear(),
			date.getUTCMonth() + months,
			1,
			date.getUTCHours(),
			date.getUTCMinutes(),
			date.getUTCSeconds(),
		),
	);
	const lastDay = new Date(
		Date.UTC(target.getUTCFullYear(), target.getUTCMonth() + 1, 0),
	).getUTCDate();
	target.setUTCDate(Math.min(day, lastDay));
	return Math.floor(target.getTime() / 1000);
}

// The paused stretch starts when the paid period ends. Stripe voids every
// invoice created before resumes_at, so resuming a day before the renewal
// it should collect keeps that renewal from being voided if the resume runs
// a little late.
export function pauseWindow(currentPeriodEnd: number, months: PauseMonths) {
	const renewsAt = addUtcMonths(currentPeriodEnd, months);
	return {
		startsAt: currentPeriodEnd,
		resumesAt: renewsAt - DAY_SECONDS,
		renewsAt,
	};
}

export const cleanText = (value: unknown, max: number) =>
	typeof value === "string" ? value.trim().slice(0, max) : "";
