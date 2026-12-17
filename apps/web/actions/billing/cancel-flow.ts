"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { sendEmail } from "@cap/database/emails/config";
import { Feedback } from "@cap/database/emails/feedback";
import {
	organizationMembers,
	organizations,
	subscriptionRetention,
	users,
} from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import {
	CAP_PAUSE_STARTS_AT_METADATA,
	capPauseStartsAt,
	isProSubscription,
	proEntitlementStatus,
	stripe,
} from "@cap/utils";
import { and, eq, isNull, lt, ne, or, sql } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { headers } from "next/headers";
import type Stripe from "stripe";
import {
	endedByCancelRequest,
	hasMarkedInvoice,
	markOpenInvoicesForVoid,
	voidMarkedOpenInvoices,
} from "@/lib/billing/void-open-invoices";
import {
	CANCEL_COMMENT_MAX_LENGTH,
	CANCELLATION_FEEDBACK,
	type CancelOffer,
	type CancelReason,
	cancelFlowOpen,
	cancelsImmediately,
	cleanText,
	DISCOUNT_CLAIM_STALE_MS,
	discountOfferOpen,
	HELP_MESSAGE_MAX_LENGTH,
	isCancelReason,
	isPauseMonths,
	isRetentionCoupon,
	offerFor,
	PAUSE_MONTHS,
	type PauseMonths,
	pauseWindow,
	RETENTION_COUPONS,
	RETENTION_PERCENT_OFF,
	retentionEligibility,
} from "@/lib/cancel-flow";
import { planPriceId } from "@/lib/checkout/plans";
import { countVideosLockedOnFreePlan } from "@/lib/free-plan-impact";
import { recordPauseFromStripe, savePause } from "@/lib/paused-plan";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";

const HELP_INBOX = "richie@cap.so";

const UNAVAILABLE = "This isn't available for your plan right now.";
const NOT_FOUND = "No active Cap Pro subscription found.";
const RATE_LIMITED = "Too many attempts. Wait a few minutes, then try again.";

export type PauseOption = { months: PauseMonths; resumesAt: number };

export type DiscountQuote = {
	interval: "month" | "year";
	percentOff: number;
	months: number | null;
	nextAmount: number | null;
	regularAmount: number | null;
	currency: string;
};

export type CancelFlowOffer =
	| {
			ok: true;
			offer: CancelOffer;
			pauseOptions: PauseOption[];
			discount: DiscountQuote | null;
			periodEnd: number;
	  }
	| { ok: false; message: string };

export type CancelFlowResult = { ok: true } | { ok: false; message: string };

export type CancelResult =
	| { ok: true; endedNow: false }
	| { ok: true; endedNow: true; invoiceVoided: boolean }
	| { ok: false; message: string };

export type PauseResult =
	| { ok: true; startsAt: number; resumesAt: number }
	| { ok: false; message: string };

export type LossSummary =
	| { ok: true; periodEnd: number; lockedVideos: number | null }
	| { ok: false; message: string };

class CancelFlowError extends Error {}

const errorMessage = (error: unknown, fallback: string) =>
	error instanceof CancelFlowError ? error.message : fallback;

const enabled = () => serverEnv().CAP_CANCEL_FLOW;

const environment = () =>
	serverEnv().VERCEL_ENV === "production" ? "production" : "development";

const getAffectedRows = (result: unknown) => {
	if (Array.isArray(result)) {
		return (
			(result[0] as { affectedRows?: number } | undefined)?.affectedRows ?? 0
		);
	}
	return (result as { affectedRows?: number } | undefined)?.affectedRows ?? 0;
};

async function ownSubscription() {
	const user = await getCurrentUser();
	if (!user) throw new CancelFlowError("Sign in to manage your plan.");

	const [owner] = await db()
		.select({
			stripeSubscriptionId: users.stripeSubscriptionId,
			stripeCustomerId: users.stripeCustomerId,
		})
		.from(users)
		.where(eq(users.id, user.id))
		.limit(1);
	if (!owner?.stripeSubscriptionId || !owner.stripeCustomerId) {
		throw new CancelFlowError(NOT_FOUND);
	}

	const subscription = await stripe().subscriptions.retrieve(
		owner.stripeSubscriptionId,
		{ expand: ["customer"] },
	);
	const customer = subscription.customer;
	const customerId = typeof customer === "string" ? customer : customer.id;
	if (
		!isProSubscription(subscription) ||
		customerId !== owner.stripeCustomerId
	) {
		throw new CancelFlowError(NOT_FOUND);
	}

	return {
		user,
		subscription,
		customerId,
		customerHasDiscount:
			typeof customer !== "string" &&
			!customer.deleted &&
			Boolean(customer.discount),
	};
}

type Owned = Awaited<ReturnType<typeof ownSubscription>>;

async function retentionRecord(userId: Owned["user"]["id"]) {
	const [record] = await db()
		.select()
		.from(subscriptionRetention)
		.where(eq(subscriptionRetention.userId, userId))
		.limit(1);
	return record ?? null;
}

async function hasOtherSeatHolders(userId: Owned["user"]["id"]) {
	const [seat] = await db()
		.select({ id: organizationMembers.id })
		.from(organizationMembers)
		.innerJoin(
			organizations,
			eq(organizations.id, organizationMembers.organizationId),
		)
		.where(
			and(
				eq(organizations.ownerId, userId),
				isNull(organizations.tombstoneAt),
				eq(organizationMembers.hasProSeat, true),
				ne(organizationMembers.userId, userId),
			),
		)
		.limit(1);
	return Boolean(seat);
}

async function eligibilityFor(owned: Owned) {
	const [record, otherSeatHolders] = await Promise.all([
		retentionRecord(owned.user.id),
		hasOtherSeatHolders(owned.user.id),
	]);
	return {
		record,
		eligibility: retentionEligibility(owned.subscription, {
			monthlyPriceId: planPriceId("monthly", environment()),
			discountUsed: !discountOfferOpen(record),
			customerHasDiscount: owned.customerHasDiscount,
			otherSeatHolders,
		}),
	};
}

async function quoteDiscount(
	owned: Owned,
	interval: "month" | "year",
): Promise<DiscountQuote> {
	const coupon = RETENTION_COUPONS[interval];
	const base: DiscountQuote = {
		interval,
		percentOff: RETENTION_PERCENT_OFF,
		months:
			interval === "month" ? RETENTION_COUPONS.month.duration_in_months : null,
		nextAmount: null,
		regularAmount: null,
		currency: owned.subscription.currency,
	};
	try {
		await ensureRetentionCoupons();
		const [regular, discounted] = await Promise.all([
			stripe().invoices.retrieveUpcoming({
				customer: owned.customerId,
				subscription: owned.subscription.id,
			}),
			stripe().invoices.retrieveUpcoming({
				customer: owned.customerId,
				subscription: owned.subscription.id,
				coupon: coupon.id,
			}),
		]);
		return {
			...base,
			nextAmount: discounted.total,
			regularAmount: regular.total,
			currency: discounted.currency,
		};
	} catch (error) {
		console.error("[cancel-flow] Could not price the retention offer", {
			userId: owned.user.id,
			error,
		});
		return base;
	}
}

let couponsReady: Promise<void> | null = null;

function ensureRetentionCoupons() {
	couponsReady ??= Promise.all(
		Object.values(RETENTION_COUPONS).map(async (coupon) => {
			try {
				await stripe().coupons.retrieve(coupon.id);
			} catch (error) {
				if ((error as { code?: string }).code !== "resource_missing") {
					throw error;
				}
				await stripe().coupons.create(
					{ ...coupon, percent_off: RETENTION_PERCENT_OFF },
					{ idempotencyKey: `coupon-${coupon.id}` },
				);
			}
		}),
	).then(
		() => undefined,
		(error) => {
			couponsReady = null;
			throw error;
		},
	);
	return couponsReady;
}

async function rateLimited(userId: string) {
	return isRateLimited(RATE_LIMIT_IDS.CHECKOUT, {
		key: `checkout:${userId}`,
	});
}

export async function getCancelOffer(
	reason: CancelReason,
): Promise<CancelFlowOffer> {
	if (!enabled() || !isCancelReason(reason)) {
		return { ok: false, message: UNAVAILABLE };
	}
	try {
		const owned = await ownSubscription();
		if (!cancelFlowOpen(owned.subscription)) {
			throw new CancelFlowError(
				"Your plan is already set to end or is paused. Use Manage billing to change it.",
			);
		}
		const { record, eligibility } = await eligibilityFor(owned);
		const offer = offerFor(reason, eligibility);

		let discount: DiscountQuote | null = null;
		if (offer.discount) {
			if (!record?.discountOfferedAt) {
				await db()
					.insert(subscriptionRetention)
					.values({ userId: owned.user.id, discountOfferedAt: new Date() })
					.onDuplicateKeyUpdate({
						set: {
							discountOfferedAt: sql`COALESCE(${subscriptionRetention.discountOfferedAt}, CURRENT_TIMESTAMP)`,
						},
					});
			}
			discount = await quoteDiscount(owned, eligibility.interval);
		}

		const periodEnd = owned.subscription.current_period_end;
		return {
			ok: true,
			offer,
			discount,
			periodEnd,
			pauseOptions: offer.pause
				? PAUSE_MONTHS.map((months) => ({
						months,
						resumesAt: pauseWindow(periodEnd, months).resumesAt,
					}))
				: [],
		};
	} catch (error) {
		return {
			ok: false,
			message: errorMessage(error, "Couldn't load your plan."),
		};
	}
}

export async function acceptRetentionDiscount(): Promise<CancelFlowResult> {
	if (!enabled()) return { ok: false, message: UNAVAILABLE };
	const user = await getCurrentUser();
	if (user && (await rateLimited(user.id))) {
		return { ok: false, message: RATE_LIMITED };
	}
	try {
		const owned = await ownSubscription();
		const current = owned.subscription.discount?.coupon?.id;
		if (isRetentionCoupon(current)) {
			if (owned.subscription.cancel_at_period_end) {
				await stripe().subscriptions.update(owned.subscription.id, {
					cancel_at_period_end: false,
				});
			}
			await db()
				.update(subscriptionRetention)
				.set({ discountRedeemedAt: new Date(), discountCouponId: current })
				.where(
					and(
						eq(subscriptionRetention.userId, owned.user.id),
						isNull(subscriptionRetention.discountRedeemedAt),
					),
				);
			return { ok: true };
		}

		const { record, eligibility } = await eligibilityFor(owned);
		if (!record?.discountOfferedAt || !eligibility.canDiscount) {
			throw new CancelFlowError(UNAVAILABLE);
		}

		// The subscription was checked for the coupon above, so a claim that
		// is still unredeemed after DISCOUNT_CLAIM_STALE_MS never reached
		// Stripe and can be taken again.
		const claim = await db()
			.update(subscriptionRetention)
			.set({ discountClaimedAt: new Date() })
			.where(
				and(
					eq(subscriptionRetention.userId, owned.user.id),
					isNull(subscriptionRetention.discountRedeemedAt),
					or(
						isNull(subscriptionRetention.discountClaimedAt),
						lt(
							subscriptionRetention.discountClaimedAt,
							new Date(Date.now() - DISCOUNT_CLAIM_STALE_MS),
						),
					),
				),
			);
		if (getAffectedRows(claim) === 0) {
			throw new CancelFlowError(UNAVAILABLE);
		}

		const coupon = RETENTION_COUPONS[eligibility.interval];
		try {
			await ensureRetentionCoupons();
			await stripe().subscriptions.update(owned.subscription.id, {
				coupon: coupon.id,
				cancel_at_period_end: false,
			});
		} catch (error) {
			await db()
				.update(subscriptionRetention)
				.set({ discountClaimedAt: null })
				.where(eq(subscriptionRetention.userId, owned.user.id));
			throw error;
		}

		await db()
			.update(subscriptionRetention)
			.set({ discountRedeemedAt: new Date(), discountCouponId: coupon.id })
			.where(eq(subscriptionRetention.userId, owned.user.id));

		revalidatePath("/dashboard/settings/organization/billing");
		return { ok: true };
	} catch (error) {
		console.error("[cancel-flow] Retention discount failed", {
			userId: user?.id,
			error: error instanceof Error ? error.message : String(error),
		});
		return {
			ok: false,
			message: errorMessage(error, "Couldn't apply the discount."),
		};
	}
}

export async function pauseSubscription(
	months: PauseMonths,
): Promise<PauseResult> {
	if (!enabled() || !isPauseMonths(months)) {
		return { ok: false, message: UNAVAILABLE };
	}
	const user = await getCurrentUser();
	if (user && (await rateLimited(user.id))) {
		return { ok: false, message: RATE_LIMITED };
	}
	try {
		const owned = await ownSubscription();
		const { subscription } = owned;
		const window = pauseWindow(subscription.current_period_end, months);

		if (subscription.pause_collection?.resumes_at === window.resumesAt) {
			await recordPauseFromStripe(owned.user.id, subscription);
			return { ok: true, ...window };
		}

		const { eligibility } = await eligibilityFor(owned);
		if (!eligibility.canPause) throw new CancelFlowError(UNAVAILABLE);

		// Saved before Stripe so a request that dies after Stripe commits still
		// leaves the dates that keep older videos shareable, then saved again
		// from Stripe's response so racing requests end on the committed pause.
		await savePause(owned.user.id, {
			subscriptionId: subscription.id,
			startsAt: window.startsAt,
			resumesAt: window.resumesAt,
		});
		const updated = await stripe().subscriptions.update(subscription.id, {
			pause_collection: { behavior: "void", resumes_at: window.resumesAt },
			metadata: { [CAP_PAUSE_STARTS_AT_METADATA]: String(window.startsAt) },
		});
		await recordPauseFromStripe(owned.user.id, updated);

		revalidatePath("/dashboard/settings/organization/billing");
		return { ok: true, ...window };
	} catch (error) {
		console.error("[cancel-flow] Pause failed", {
			userId: user?.id,
			error: error instanceof Error ? error.message : String(error),
		});
		return {
			ok: false,
			message: errorMessage(error, "Couldn't pause your plan."),
		};
	}
}

export async function resumeSubscription(): Promise<CancelFlowResult> {
	const user = await getCurrentUser();
	if (user && (await rateLimited(user.id))) {
		return { ok: false, message: RATE_LIMITED };
	}
	try {
		const owned = await ownSubscription();
		const { subscription } = owned;
		if (!subscription.pause_collection) return { ok: true };
		if (capPauseStartsAt(subscription) === null) {
			throw new CancelFlowError(
				"This pause can't be changed here. Email hello@cap.so and we'll sort it out.",
			);
		}

		const started =
			proEntitlementStatus(subscription) === "paused" &&
			subscription.status === "active";
		const params: Stripe.SubscriptionUpdateParams = {
			pause_collection: "",
			metadata: { [CAP_PAUSE_STARTS_AT_METADATA]: "" },
		};
		if (started) {
			params.billing_cycle_anchor = "now";
			params.proration_behavior = "none";
		}
		const updated = await stripe().subscriptions.update(
			subscription.id,
			params,
		);

		await db()
			.update(users)
			.set({ stripeSubscriptionStatus: proEntitlementStatus(updated) })
			.where(
				and(
					eq(users.id, owned.user.id),
					eq(users.stripeSubscriptionId, updated.id),
				),
			);
		await db()
			.update(subscriptionRetention)
			.set({ pauseStartsAt: null, pauseResumesAt: null })
			.where(eq(subscriptionRetention.userId, owned.user.id));

		revalidatePath("/dashboard", "layout");
		return { ok: true };
	} catch (error) {
		console.error("[cancel-flow] Resume failed", {
			userId: user?.id,
			error: error instanceof Error ? error.message : String(error),
		});
		return {
			ok: false,
			message: errorMessage(error, "Couldn't resume your plan."),
		};
	}
}

export async function sendCancelHelp(input: {
	message: string;
}): Promise<CancelFlowResult> {
	if (!enabled()) return { ok: false, message: UNAVAILABLE };
	const message =
		cleanText(input?.message, HELP_MESSAGE_MAX_LENGTH) ||
		"They didn't add any details.";

	const user = await getCurrentUser();
	if (!user) return { ok: false, message: "Sign in to send this." };
	if (
		await isRateLimited(RATE_LIMIT_IDS.DESKTOP_FEEDBACK, {
			key: `cancel-help:${user.id}`,
		})
	) {
		return { ok: false, message: RATE_LIMITED };
	}

	try {
		const owned = await ownSubscription();
		const item = owned.subscription.items.data[0];
		const seats = item?.quantity ?? 1;
		const plan = [
			"Cap Pro",
			item?.price.recurring?.interval === "year" ? "yearly" : "monthly",
			`${seats} ${seats === 1 ? "seat" : "seats"}`,
			owned.subscription.status,
		].join(", ");
		const userAgent = cleanText((await headers()).get("user-agent"), 300);

		const result = await sendEmail({
			email: HELP_INBOX,
			subject: "Cancel help request",
			react: Feedback({
				userEmail: user.email,
				feedback: [
					message,
					"",
					`Account: ${user.id}`,
					`Plan: ${plan}`,
					"Sent from the cancel screen in billing settings.",
				].join("\n"),
				os: userAgent || undefined,
			}),
			replyTo: user.email,
			fromOverride: "Richie from Cap <richie@send.cap.so>",
		});
		if (result?.error) throw new Error(result.error.message);
		return { ok: true };
	} catch (error) {
		console.error("[cancel-flow] Help message failed", {
			userId: user.id,
			error: error instanceof Error ? error.message : String(error),
		});
		return {
			ok: false,
			message: errorMessage(
				error,
				"Couldn't send that. Email hello@cap.so and we'll reply within a day.",
			),
		};
	}
}

export async function getLossSummary(): Promise<LossSummary> {
	if (!enabled()) return { ok: false, message: UNAVAILABLE };
	try {
		const owned = await ownSubscription();
		const lockedVideos = await countVideosLockedOnFreePlan(owned.user.id).catch(
			(error) => {
				console.error("[cancel-flow] Could not count affected videos", {
					userId: owned.user.id,
					error,
				});
				return null;
			},
		);
		return {
			ok: true,
			periodEnd: owned.subscription.current_period_end,
			lockedVideos,
		};
	} catch (error) {
		return {
			ok: false,
			message: errorMessage(error, "Couldn't load your plan."),
		};
	}
}

export async function cancelSubscription(input: {
	reason: CancelReason;
	comment?: string;
}): Promise<CancelResult> {
	if (!enabled() || !isCancelReason(input?.reason)) {
		return { ok: false, message: UNAVAILABLE };
	}
	const user = await getCurrentUser();
	if (user && (await rateLimited(user.id))) {
		return { ok: false, message: RATE_LIMITED };
	}
	try {
		const owned = await ownSubscription();
		const { subscription } = owned;
		const comment = cleanText(input.comment, CANCEL_COMMENT_MAX_LENGTH);
		const cancellationDetails = {
			feedback: CANCELLATION_FEEDBACK[input.reason],
			...(comment ? { comment } : {}),
		};

		// Resolves to how many marked invoices were voided, or null on failure.
		const voidMarked = () =>
			voidMarkedOpenInvoices(subscription.id).catch((error) => {
				console.error("[cancel-flow] Could not void open invoices", {
					userId: owned.user.id,
					subscriptionId: subscription.id,
					error: error instanceof Error ? error.message : String(error),
				});
				return null;
			});
		const endedNow = (voided: number | null): CancelResult => {
			revalidatePath("/dashboard", "layout");
			return { ok: true, endedNow: true, invoiceVoided: voided !== null };
		};

		if (cancelsImmediately(subscription)) {
			await markOpenInvoicesForVoid(subscription.id);
			await stripe().subscriptions.cancel(subscription.id, {
				cancellation_details: cancellationDetails,
				invoice_now: false,
				prorate: false,
			});
			return endedNow(await voidMarked());
		}

		// A retry after the plan ended but its renewal could not be voided.
		if (
			subscription.status === "canceled" &&
			endedByCancelRequest(subscription)
		) {
			const voided = await voidMarked();
			if (voided !== 0) return endedNow(voided);
			// Nothing left open: an earlier request or the webhook voided it.
			if (await hasMarkedInvoice(subscription.id)) return endedNow(0);
		}

		if (subscription.cancel_at_period_end) return { ok: true, endedNow: false };
		if (
			subscription.status !== "active" &&
			subscription.status !== "trialing"
		) {
			throw new CancelFlowError(
				"This plan can't be canceled here. Use Manage billing instead.",
			);
		}

		await stripe().subscriptions.update(subscription.id, {
			cancel_at_period_end: true,
			cancellation_details: cancellationDetails,
		});

		revalidatePath("/dashboard/settings/organization/billing");
		return { ok: true, endedNow: false };
	} catch (error) {
		console.error("[cancel-flow] Cancel failed", {
			userId: user?.id,
			error: error instanceof Error ? error.message : String(error),
		});
		return {
			ok: false,
			message: errorMessage(
				error,
				"Couldn't cancel here. Use Manage billing to cancel in Stripe.",
			),
		};
	}
}
