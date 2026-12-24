"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import {
	organizationMembers,
	organizations,
	users,
} from "@cap/database/schema";
import { isProSubscription, stripe } from "@cap/utils";
import type { Organisation } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import type Stripe from "stripe";
import { calculateProSeats } from "@/utils/organization";

type SeatChangeFailure = {
	success: false;
	message: string;
	paymentUrl?: string;
};

class SeatChangeError extends Error {
	constructor(
		message: string,
		readonly paymentUrl?: string,
	) {
		super(message);
	}
}

function seatChangeFailure(error: unknown): SeatChangeFailure {
	if (!(error instanceof SeatChangeError)) throw error;
	return {
		success: false,
		message: error.message,
		...(error.paymentUrl ? { paymentUrl: error.paymentUrl } : {}),
	};
}

function stripeId(value: string | { id: string } | null | undefined) {
	return typeof value === "string" ? value : value?.id;
}

async function pendingPaymentError(
	subscription: Stripe.Subscription,
	item: Stripe.SubscriptionItem,
	quantity: number,
) {
	const pendingItems = subscription.pending_update?.subscription_items;
	const pendingItem = pendingItems?.[0];
	if (
		pendingItems?.length !== 1 ||
		pendingItem?.id !== item.id ||
		pendingItem.quantity !== quantity ||
		pendingItem.price.id !== item.price.id
	) {
		return new SeatChangeError(
			"Another plan change is awaiting payment. Check your invoices in Billing before changing seats.",
		);
	}

	const latest = subscription.latest_invoice;
	const invoice =
		typeof latest === "string"
			? await stripe().invoices.retrieve(latest)
			: latest;
	if (
		invoice?.status !== "open" ||
		invoice.billing_reason !== "subscription_update" ||
		stripeId(invoice.subscription) !== subscription.id ||
		stripeId(invoice.customer) !== stripeId(subscription.customer) ||
		!invoice.hosted_invoice_url?.startsWith("https://invoice.stripe.com/")
	) {
		return new SeatChangeError(
			"We couldn't confirm this payment. Check your invoices in Billing and refresh before trying again.",
		);
	}

	return new SeatChangeError(
		`Your change to ${quantity} seats is waiting for payment.`,
		invoice.hosted_invoice_url,
	);
}

async function getOwnerSubscription(
	organizationId: Organisation.OrganisationId,
	newQuantity: number,
) {
	const user = await getCurrentUser();
	if (!user) throw new SeatChangeError("Sign in again to manage seats.");

	const [organization] = await db()
		.select()
		.from(organizations)
		.where(eq(organizations.id, organizationId))
		.limit(1);

	if (!organization || organization.ownerId !== user.id)
		throw new SeatChangeError("Only the organization owner can manage seats.");

	const [owner] = await db()
		.select({
			stripeSubscriptionId: users.stripeSubscriptionId,
			stripeCustomerId: users.stripeCustomerId,
			inviteQuota: users.inviteQuota,
		})
		.from(users)
		.where(eq(users.id, user.id))
		.limit(1);

	if (!owner?.stripeSubscriptionId || !owner.stripeCustomerId) {
		throw new SeatChangeError("No active subscription found");
	}

	const subscription = await stripe().subscriptions.retrieve(
		owner.stripeSubscriptionId,
	);
	const customerId = stripeId(subscription.customer);
	if (
		!isProSubscription(subscription) ||
		customerId !== owner.stripeCustomerId
	) {
		throw new SeatChangeError("No matching Cap Pro subscription found");
	}

	if (
		subscription.status === "canceled" ||
		subscription.status === "incomplete_expired"
	) {
		throw new SeatChangeError(
			"This plan has ended. Refresh Billing to see your current plan.",
		);
	}

	if (subscription.pause_collection) {
		throw new SeatChangeError(
			"Seats can't change while your plan is paused. Email hello@cap.so and we'll sort it out.",
		);
	}

	const subscriptionItem = subscription.items.data[0];
	if (!subscriptionItem) {
		throw new SeatChangeError("No subscription item found");
	}

	if (newQuantity > 0 && subscription.pending_update) {
		throw await pendingPaymentError(
			subscription,
			subscriptionItem,
			newQuantity,
		);
	}

	const allMembers = await db()
		.select({
			id: organizationMembers.id,
			userId: organizationMembers.userId,
			hasProSeat: organizationMembers.hasProSeat,
		})
		.from(organizationMembers)
		.where(eq(organizationMembers.organizationId, organizationId));

	const { proSeatsUsed } = calculateProSeats({
		inviteQuota: owner.inviteQuota ?? 1,
		ownerId: user.id,
		ownerIsPro: true,
		members: allMembers,
	});

	return { owner, subscription, subscriptionItem, proSeatsUsed, user };
}

const MAX_SEATS = 500;

function validateQuantity(quantity: number): void {
	if (!Number.isInteger(quantity) || quantity < 1 || quantity > MAX_SEATS) {
		throw new SeatChangeError(
			`Quantity must be an integer between 1 and ${MAX_SEATS}`,
		);
	}
}

export async function previewSeatChange(
	organizationId: Organisation.OrganisationId,
	newQuantity: number,
) {
	return previewSeats(organizationId, newQuantity).catch(seatChangeFailure);
}

async function previewSeats(
	organizationId: Organisation.OrganisationId,
	newQuantity: number,
) {
	validateQuantity(newQuantity);
	const { owner, subscription, subscriptionItem, proSeatsUsed } =
		await getOwnerSubscription(organizationId, newQuantity);
	const customerId = owner.stripeCustomerId;
	const subscriptionId = owner.stripeSubscriptionId;

	if (!customerId || !subscriptionId) {
		throw new SeatChangeError("No active subscription found");
	}

	if (newQuantity < proSeatsUsed) {
		throw new SeatChangeError(
			`Cannot reduce below ${proSeatsUsed} seats (currently assigned)`,
		);
	}

	const currentQuantity = subscriptionItem.quantity ?? 1;

	// Decreases don't prorate: the current period stays fully paid and no
	// credit is issued, so the preview must not advertise one.
	const previewParams = {
		customer: customerId,
		subscription: subscriptionId,
		subscription_items: [
			{
				id: subscriptionItem.id,
				quantity: newQuantity,
			},
		],
		subscription_proration_behavior:
			newQuantity > currentQuantity
				? ("create_prorations" as const)
				: ("none" as const),
	};

	const preview = await stripe().invoices.retrieveUpcoming(previewParams);
	const previewLines = preview.lines.has_more
		? await stripe()
				.invoices.listUpcomingLines(previewParams)
				.autoPagingToArray({ limit: 1000 })
		: preview.lines.data;

	let proratedAmount = previewLines.reduce((total, line) => {
		if (!line.proration) return total;
		return total + line.amount;
	}, 0);

	if (proratedAmount === 0 && newQuantity !== currentQuantity) {
		const currentPeriodEnd = subscription.current_period_end;
		proratedAmount = previewLines.reduce((total, line) => {
			if (line.period.end <= currentPeriodEnd) {
				return total + line.amount;
			}
			return total;
		}, 0);
	}

	const nextPaymentDate = preview.period_end;
	// Lines starting after this period are the next full period at the new
	// quantity, priced by Stripe, so tiered prices are quoted correctly.
	const recurringAmount = previewLines.reduce(
		(total, line) =>
			!line.proration && line.period.start >= subscription.current_period_end
				? total + line.amount
				: total,
		0,
	);

	return {
		success: true as const,
		proratedAmount,
		recurringAmount,
		nextPaymentDate,
		currentQuantity,
		newQuantity,
		currency: preview.currency,
		restartsRenewal:
			newQuantity > currentQuantity && subscription.cancel_at_period_end,
	};
}

export async function updateSeatQuantity(
	organizationId: Organisation.OrganisationId,
	newQuantity: number,
) {
	return updateSeats(organizationId, newQuantity).catch(seatChangeFailure);
}

async function updateSeats(
	organizationId: Organisation.OrganisationId,
	newQuantity: number,
) {
	if (
		!Number.isInteger(newQuantity) ||
		newQuantity < 0 ||
		newQuantity > MAX_SEATS
	) {
		throw new SeatChangeError(
			`Quantity must be an integer between 0 and ${MAX_SEATS}`,
		);
	}
	const { subscription, subscriptionItem, proSeatsUsed, user } =
		await getOwnerSubscription(organizationId, newQuantity);
	const currentQuantity = subscriptionItem.quantity ?? 1;

	// Zero seats means canceling Cap Pro. The paid period stays active until
	// it expires (no refund); the deletion webhook then downgrades the account
	// and cancels any Signed BAA subscription.
	if (newQuantity === 0) {
		if (proSeatsUsed > 1) {
			throw new SeatChangeError(
				"Remove Pro seats from your members before canceling the subscription",
			);
		}
		await stripe().subscriptions.update(subscription.id, {
			cancel_at_period_end: true,
		});
		revalidatePath("/dashboard/settings/organization");
		return {
			success: true as const,
			newQuantity: currentQuantity,
			cancelAtPeriodEnd: true,
		};
	}

	if (newQuantity < proSeatsUsed) {
		throw new SeatChangeError(
			`Cannot reduce below ${proSeatsUsed} seats (currently assigned)`,
		);
	}

	const isSeatIncrease = newQuantity > currentQuantity;
	const clearsScheduledCancellation =
		isSeatIncrease && subscription.cancel_at_period_end;
	// Stripe rejects cancel_at_period_end combined with
	// payment_behavior=pending_if_incomplete, so increases clear cancellation
	// first. Every failure path afterwards must re-schedule it: the committed
	// quantity self-heals locally via the customer.subscription.updated
	// webhook, but nothing re-schedules a dropped cancellation, which would
	// silently resume renewal.
	const restoreScheduledCancellation = async (failureMessage: string) => {
		try {
			await stripe().subscriptions.update(subscription.id, {
				cancel_at_period_end: true,
			});
		} catch (restoreError) {
			console.error(
				"Failed to restore scheduled Cap Pro cancellation",
				subscription.id,
				restoreError,
			);
			throw new SeatChangeError(failureMessage);
		}
	};

	try {
		if (clearsScheduledCancellation) {
			await stripe().subscriptions.update(subscription.id, {
				cancel_at_period_end: false,
			});
		}

		const updatedSubscription = await stripe().subscriptions.update(
			subscription.id,
			{
				items: [
					{
						id: subscriptionItem.id,
						quantity: newQuantity,
					},
				],
				proration_behavior: isSeatIncrease ? "always_invoice" : "none",
				...(isSeatIncrease
					? { payment_behavior: "pending_if_incomplete" as const }
					: {}),
			},
		);

		if (isSeatIncrease && updatedSubscription.pending_update) {
			throw await pendingPaymentError(
				updatedSubscription,
				subscriptionItem,
				newQuantity,
			);
		}
	} catch (error) {
		if (clearsScheduledCancellation) {
			await restoreScheduledCancellation(
				"We couldn't complete the seat change or keep your scheduled cancellation. Please contact support.",
			);
		}
		throw error;
	}

	try {
		await db()
			.update(users)
			.set({ inviteQuota: newQuantity })
			.where(eq(users.id, user.id));
	} catch (dbError) {
		console.error(
			"CRITICAL: Stripe updated to quantity",
			newQuantity,
			"but DB update failed for user",
			user.id,
			dbError,
		);
		// The committed quantity stays: the customer.subscription.updated
		// webhook recomputes inviteQuota from Stripe, so local state
		// self-heals. Only the cleared cancellation needs compensating here.
		if (clearsScheduledCancellation) {
			await restoreScheduledCancellation(
				`Stripe updated your plan to ${newQuantity} seats, but Cap couldn't sync the change or keep your scheduled cancellation. Contact support before trying again.`,
			);
			throw new SeatChangeError(
				`Stripe updated your plan to ${newQuantity} seats and your scheduled cancellation was kept. Cap is still syncing. Refresh before trying again.`,
			);
		}
		throw new SeatChangeError(
			`Stripe updated your plan to ${newQuantity} seats. Cap is still syncing. Refresh before trying again.`,
		);
	}

	revalidatePath("/dashboard/settings/organization");

	return {
		success: true as const,
		newQuantity,
		cancelAtPeriodEnd:
			subscription.cancel_at_period_end && !clearsScheduledCancellation,
	};
}
