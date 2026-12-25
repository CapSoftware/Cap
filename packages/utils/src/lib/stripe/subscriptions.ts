import {
	STRIPE_SAML_SSO_LEGACY_PRICE_ID,
	STRIPE_SAML_SSO_PRICE_ID,
	STRIPE_SAML_SSO_PRODUCT_ID,
	STRIPE_SCIM_PRICE_ID,
	STRIPE_SIGNED_BAA_PRICE_IDS,
} from "../../constants/plans.ts";

type SubscriptionIdentity = {
	metadata?: Record<string, string> | null;
	items?: {
		data: {
			price?: {
				id?: string;
				product?: string | { id: string } | null;
			} | null;
		}[];
	};
};

export function isSsoPrice(priceId: string | null | undefined) {
	return (
		priceId === STRIPE_SAML_SSO_PRICE_ID ||
		priceId === STRIPE_SAML_SSO_LEGACY_PRICE_ID
	);
}

export function isSsoSubscription(subscription: SubscriptionIdentity) {
	return (
		subscription.metadata?.type === "saml_sso" ||
		subscription.items?.data.some((item) => {
			const product = item.price?.product;
			return (
				isSsoPrice(item.price?.id) ||
				(typeof product === "string" ? product : product?.id) ===
					STRIPE_SAML_SSO_PRODUCT_ID
			);
		}) === true
	);
}

export function isScimPrice(priceId: string | null | undefined) {
	return (
		Boolean(priceId) &&
		(priceId === STRIPE_SCIM_PRICE_ID ||
			priceId === process.env.STRIPE_SCIM_PRICE_ID)
	);
}

export function isStandaloneScimSubscription(
	subscription: SubscriptionIdentity,
) {
	const items = subscription.items?.data ?? [];
	return (
		subscription.metadata?.type === "scim" ||
		(items.length > 0 && items.every((item) => isScimPrice(item.price?.id)))
	);
}

export function isProSubscription(subscription: SubscriptionIdentity) {
	return (
		!isSsoSubscription(subscription) &&
		!isStandaloneScimSubscription(subscription) &&
		subscription.metadata?.type !== "signed_baa" &&
		!subscription.items?.data.some((item) =>
			Object.values(STRIPE_SIGNED_BAA_PRICE_IDS).some(
				(priceId) => priceId === item.price?.id,
			),
		)
	);
}

export function hasSsoAccess(
	billing: { status: string; paidThrough: Date | null } | null | undefined,
	now = new Date(),
) {
	if (
		!billing?.paidThrough ||
		(billing.status !== "active" && billing.status !== "past_due")
	)
		return false;

	const paidThrough = billing.paidThrough.getTime();
	const grace = billing.status === "past_due" ? 7 * 24 * 60 * 60 * 1000 : 0;
	return Number.isFinite(paidThrough) && now.getTime() < paidThrough + grace;
}

export const CAP_PAUSE_STARTS_AT_METADATA = "cap_pause_starts_at";

type PausableSubscription = {
	status: string;
	current_period_start: number;
	pause_collection?: { resumes_at?: number | null } | null;
	metadata?: Record<string, string> | null;
};

export function capPauseStartsAt(subscription: {
	pause_collection?: unknown;
	metadata?: Record<string, string> | null;
}) {
	if (!subscription.pause_collection) return null;
	const startsAt = Number(
		subscription.metadata?.[CAP_PAUSE_STARTS_AT_METADATA],
	);
	return Number.isFinite(startsAt) && startsAt > 0 ? startsAt : null;
}

// Stripe keeps a subscription "active" while its collection is paused, so the
// entitlement stored on the user is "paused" once a pause chosen in Cap
// begins at the end of the paid period. A pause set anywhere else carries no
// start date and keeps the subscription's own status, because it can be on a
// plan that is already paid for.
export function proEntitlementStatus(subscription: PausableSubscription) {
	if (subscription.status !== "active") return subscription.status;
	const startsAt = capPauseStartsAt(subscription);
	if (startsAt === null || subscription.current_period_start < startsAt) {
		return subscription.status;
	}
	return "paused";
}
