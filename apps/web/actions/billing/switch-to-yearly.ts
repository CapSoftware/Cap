"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { users } from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { isProSubscription, stripe } from "@cap/utils";
import { eq } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { planPriceId } from "@/lib/checkout/plans";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";

export type YearlySwitchPreview =
	| {
			ok: true;
			quantity: number;
			dueToday: number;
			yearlyAmount: number;
			renewsOn: number;
			currency: string;
			prorationDate: number;
	  }
	| { ok: false; message: string };

export type YearlySwitchQuote = {
	quantity: number;
	dueToday: number;
	prorationDate: number;
};

export type YearlySwitchResult = { ok: true } | { ok: false; message: string };

const errorMessage = (error: unknown, fallback: string) =>
	error instanceof Error && error.message ? error.message : fallback;

const QUOTE_MAX_AGE_SECONDS = 60 * 60;

const QUOTE_CHANGED =
	"Your yearly price changed since it was shown. Refresh the page to see the new amount.";

const CANT_SWITCH_HERE =
	"This plan can't switch to yearly here. Email hello@cap.so and we'll do it for you.";

async function switchableSubscription() {
	const user = await getCurrentUser();
	if (!user) throw new Error("Sign in to change your plan.");

	const [owner] = await db()
		.select({
			stripeSubscriptionId: users.stripeSubscriptionId,
			stripeCustomerId: users.stripeCustomerId,
		})
		.from(users)
		.where(eq(users.id, user.id))
		.limit(1);

	if (!owner?.stripeSubscriptionId || !owner.stripeCustomerId) {
		throw new Error("No active Cap Pro subscription found.");
	}

	const environment =
		serverEnv().VERCEL_ENV === "production" ? "production" : "development";
	const yearlyPriceId = planPriceId("yearly", environment);
	const subscription = await stripe().subscriptions.retrieve(
		owner.stripeSubscriptionId,
	);
	const customerId =
		typeof subscription.customer === "string"
			? subscription.customer
			: subscription.customer.id;
	if (
		!isProSubscription(subscription) ||
		customerId !== owner.stripeCustomerId
	) {
		throw new Error("No active Cap Pro subscription found.");
	}
	if (subscription.status === "past_due") {
		throw new Error(
			"Your last payment didn't go through. Update your card in billing settings first.",
		);
	}
	if (subscription.status !== "active") {
		throw new Error("Only an active Cap Pro plan can switch to yearly.");
	}
	if (subscription.cancel_at_period_end) {
		throw new Error(
			"Your plan is set to end. Resume it in billing settings before switching to yearly.",
		);
	}
	if (subscription.pause_collection) {
		throw new Error(
			"Your plan is paused, so it can't switch to yearly right now. Email hello@cap.so and we'll sort it out.",
		);
	}

	const item = subscription.items.data[0];
	if (!item || subscription.items.data.length !== 1) {
		throw new Error(CANT_SWITCH_HERE);
	}
	if (item.price.recurring?.interval === "year") {
		throw new Error("You're already billed yearly.");
	}
	if (item.price.id !== planPriceId("monthly", environment)) {
		throw new Error(CANT_SWITCH_HERE);
	}

	return {
		customerId,
		subscription,
		item,
		yearlyPriceId,
		quantity: item.quantity ?? 1,
	};
}

type Switchable = Awaited<ReturnType<typeof switchableSubscription>>;

// Changing the interval moves the billing anchor to the proration date, so
// Stripe's upcoming invoice is the one charged on switching: a year at the new
// price less credit for the unused part of the current month. Pinning the
// proration date makes the switch charge exactly what was quoted.
async function quoteSwitch(
	{ customerId, subscription, item, yearlyPriceId, quantity }: Switchable,
	prorationDate: number,
) {
	const preview = await stripe().invoices.retrieveUpcoming({
		customer: customerId,
		subscription: subscription.id,
		subscription_items: [{ id: item.id, price: yearlyPriceId, quantity }],
		subscription_proration_behavior: "always_invoice",
		subscription_proration_date: prorationDate,
	});
	const yearlyLines = preview.lines.data.filter((line) => !line.proration);
	const yearlyAmount = yearlyLines.reduce(
		(total, line) => total + line.amount,
		0,
	);
	const renewsOn = yearlyLines[0]?.period.end;
	if (!renewsOn) throw new Error("Couldn't price the yearly plan.");

	return {
		quantity,
		dueToday: Math.max(0, preview.amount_due),
		yearlyAmount,
		renewsOn,
		currency: preview.currency,
		prorationDate,
	};
}

export async function previewYearlySwitch(): Promise<YearlySwitchPreview> {
	try {
		const switchable = await switchableSubscription();
		const quote = await quoteSwitch(switchable, Math.floor(Date.now() / 1000));
		return { ok: true, ...quote };
	} catch (error) {
		return {
			ok: false,
			message: errorMessage(error, "Couldn't price the yearly plan."),
		};
	}
}

export async function switchToYearly(
	quoted: YearlySwitchQuote,
): Promise<YearlySwitchResult> {
	if (
		!Number.isInteger(quoted?.quantity) ||
		!Number.isInteger(quoted?.dueToday) ||
		!Number.isInteger(quoted?.prorationDate)
	) {
		return { ok: false, message: QUOTE_CHANGED };
	}
	const user = await getCurrentUser();
	if (
		user &&
		(await isRateLimited(RATE_LIMIT_IDS.CHECKOUT, {
			key: `checkout:${user.id}`,
		}))
	) {
		return {
			ok: false,
			message: "Too many attempts. Wait a few minutes, then try again.",
		};
	}
	try {
		const switchable = await switchableSubscription();
		const { subscription, item, yearlyPriceId, quantity } = switchable;
		// Stripe resets an item's quantity to 1 when its price changes without
		// one, and has no compare-and-set, so the switch must send a quantity.
		// Requiring the quoted one means seats added in another tab since the
		// quote are never written back over, and the charge matches the quote.
		if (quantity !== quoted.quantity) {
			return {
				ok: false,
				message:
					"Your seat count changed since this price was shown. Refresh the page to see the new yearly price.",
			};
		}

		const now = Math.floor(Date.now() / 1000);
		if (
			quoted.prorationDate > now ||
			now - quoted.prorationDate > QUOTE_MAX_AGE_SECONDS ||
			quoted.prorationDate < subscription.current_period_start
		) {
			return { ok: false, message: QUOTE_CHANGED };
		}
		const quote = await quoteSwitch(switchable, quoted.prorationDate);
		if (quote.dueToday !== quoted.dueToday) {
			return { ok: false, message: QUOTE_CHANGED };
		}

		// pending_if_incomplete leaves the monthly plan untouched when the
		// yearly charge fails or needs authentication, instead of switching
		// the plan and leaving an unpaid invoice behind.
		const updated = await stripe().subscriptions.update(subscription.id, {
			items: [{ id: item.id, price: yearlyPriceId, quantity }],
			proration_behavior: "always_invoice",
			proration_date: quoted.prorationDate,
			payment_behavior: "pending_if_incomplete",
		});
		if (updated.pending_update) {
			return {
				ok: false,
				message:
					"Your card was declined for the yearly charge, so you're still on monthly. Update your card in billing settings and try again.",
			};
		}

		revalidatePath("/dashboard/settings/organization");
		return { ok: true };
	} catch (error) {
		return {
			ok: false,
			message: errorMessage(error, "Couldn't switch your plan to yearly."),
		};
	}
}
