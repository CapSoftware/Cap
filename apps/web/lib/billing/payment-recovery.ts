import { randomBytes, timingSafeEqual } from "node:crypto";
import { db } from "@cap/database";
import { sendEmail } from "@cap/database/emails/config";
import {
	PaymentRecovery,
	paymentRecoverySubject,
} from "@cap/database/emails/payment-recovery";
import { greetingFirstName } from "@cap/database/helpers";
import {
	type PaymentRecoveryStep,
	paymentRecoveries,
	users,
} from "@cap/database/schema";
import { buildEnv, serverEnv } from "@cap/env";
import { stripe, userIsPro } from "@cap/utils";
import type { User } from "@cap/web-domain";
import { and, asc, eq, isNotNull, isNull, lte, or, sql } from "drizzle-orm";
import type Stripe from "stripe";
import { checkoutPath, parseCheckoutSeats } from "@/lib/checkout/plans";
import { trackServerEvent } from "@/lib/server-analytics";

const DAY_MS = 24 * 60 * 60 * 1000;
// Mirrors the Stripe Billing retry settings: retries run for 14 days after
// the first failure and the subscription is canceled at the last one, so the
// final email goes out a day before that.
export const RETRY_WINDOW_MS = 14 * DAY_MS;
export const REMINDER_AFTER_MS = 3 * DAY_MS;
export const FINAL_AFTER_MS = 13 * DAY_MS;
const CRON_BATCH = 50;
const LEASE_MS = 10 * 60 * 1000;
const CRON_RETRY_MS = 60 * 60 * 1000;

export const UPDATE_CARD_PATH = "/api/billing/update-card";
export const BILLING_PATH = "/dashboard/settings/organization/billing";
export const CARD_UPDATE_COOKIE = "cap_card_update";
export const CARD_UPDATE_TTL_MS = 30 * 60 * 1000;

export const newCardUpdateToken = () => randomBytes(24).toString("base64url");

export function cardUpdateTokenMatches(
	state: string | null | undefined,
	cookie: string | null | undefined,
) {
	if (!state || !cookie) return false;
	const a = Buffer.from(state);
	const b = Buffer.from(cookie);
	return a.length === b.length && timingSafeEqual(a, b);
}

export const paymentRecoveryEnabled = () =>
	serverEnv().CAP_PAYMENT_RECOVERY === true;

export type RecoveryRow = {
	invoiceId: string;
	userId: string;
	firstFailedAt: Date;
	firstSentAt: Date | null;
	reminderSentAt: Date | null;
	finalSentAt: Date | null;
	clicks: number;
	recoveredAt: Date | null;
	closedAt: Date | null;
};

export type InvoiceState = "open" | "paid" | "closed";

export type Recipient = { email: string; firstName: string };

export type RecoveryDeps = {
	load: (invoiceId: string) => Promise<RecoveryRow | null>;
	invoiceState: (invoiceId: string) => Promise<InvoiceState>;
	claim: (
		row: RecoveryRow,
		step: PaymentRecoveryStep,
		now: Date,
	) => Promise<boolean>;
	markSent: (
		row: RecoveryRow,
		step: PaymentRecoveryStep,
		now: Date,
	) => Promise<void>;
	release: (row: RecoveryRow) => Promise<void>;
	reschedule: (invoiceId: string, at: Date | null) => Promise<void>;
	close: (invoiceId: string, now: Date) => Promise<void>;
	recover: (
		row: RecoveryRow,
		afterStep: PaymentRecoveryStep | "none",
		now: Date,
	) => Promise<boolean>;
	recipient: (userId: string) => Promise<Recipient | null>;
	send: (input: {
		invoiceId: string;
		step: PaymentRecoveryStep;
		recipient: Recipient;
	}) => Promise<"sent" | "unavailable">;
	track: (
		userId: string,
		event: string,
		properties: Record<string, unknown>,
	) => void;
};

const STEP_COLUMN = {
	first: "firstSentAt",
	reminder: "reminderSentAt",
	final: "finalSentAt",
} as const satisfies Record<PaymentRecoveryStep, keyof RecoveryRow>;

export function dueStep(
	row: RecoveryRow,
	now: Date,
): PaymentRecoveryStep | null {
	if (row.recoveredAt || row.closedAt || row.finalSentAt) return null;
	const elapsed = now.getTime() - row.firstFailedAt.getTime();
	if (elapsed >= RETRY_WINDOW_MS) return null;
	if (elapsed >= FINAL_AFTER_MS) return "final";
	if (row.reminderSentAt) return null;
	if (elapsed >= REMINDER_AFTER_MS) return "reminder";
	if (row.firstSentAt) return null;
	return "first";
}

export function nextDueAt(row: RecoveryRow): Date | null {
	if (row.recoveredAt || row.closedAt || row.finalSentAt) return null;
	const first = row.firstFailedAt.getTime();
	if (row.reminderSentAt) return new Date(first + FINAL_AFTER_MS);
	if (row.firstSentAt) return new Date(first + REMINDER_AFTER_MS);
	return row.firstFailedAt;
}

export const lastStepSent = (row: RecoveryRow): PaymentRecoveryStep | "none" =>
	row.finalSentAt
		? "final"
		: row.reminderSentAt
			? "reminder"
			: row.firstSentAt
				? "first"
				: "none";

export type AdvanceOutcome =
	| { sent: true; step: PaymentRecoveryStep }
	| {
			sent: false;
			reason:
				| "missing"
				| "not_due"
				| "recovered"
				| "closed"
				| "claimed"
				| "no_recipient"
				| "unavailable";
	  };

export async function advancePaymentRecovery(
	invoiceId: string,
	now: Date,
	deps: RecoveryDeps = liveRecoveryDeps(),
): Promise<AdvanceOutcome> {
	const row = await deps.load(invoiceId);
	if (!row) return { sent: false, reason: "missing" };

	const step = dueStep(row, now);
	if (!step) {
		if (
			!row.recoveredAt &&
			!row.closedAt &&
			now.getTime() - row.firstFailedAt.getTime() >= RETRY_WINDOW_MS
		) {
			await deps.close(invoiceId, now);
			return { sent: false, reason: "closed" };
		}
		await deps.reschedule(invoiceId, nextDueAt(row));
		return { sent: false, reason: "not_due" };
	}

	const state = await deps.invoiceState(invoiceId);
	if (state === "paid") {
		await markRecovered(row, now, deps);
		return { sent: false, reason: "recovered" };
	}
	if (state === "closed") {
		await deps.close(invoiceId, now);
		return { sent: false, reason: "closed" };
	}

	const recipient = await deps.recipient(row.userId);
	if (!recipient) {
		await deps.close(invoiceId, now);
		return { sent: false, reason: "no_recipient" };
	}

	if (!(await deps.claim(row, step, now))) {
		return { sent: false, reason: "claimed" };
	}

	let delivery: "sent" | "unavailable";
	try {
		delivery = await deps.send({ invoiceId, step, recipient });
	} catch (error) {
		await deps.release(row);
		throw error;
	}
	if (delivery === "unavailable") {
		await deps.release(row);
		return { sent: false, reason: "unavailable" };
	}

	await deps.markSent(row, step, now);
	deps.track(row.userId, "payment_recovery_email_sent", { step });
	return { sent: true, step };
}

async function markRecovered(
	row: RecoveryRow,
	now: Date,
	deps: Pick<RecoveryDeps, "recover" | "track">,
) {
	if (row.recoveredAt) return;
	const afterStep = lastStepSent(row);
	if (await deps.recover(row, afterStep, now)) {
		deps.track(row.userId, "payment_recovery_invoice_recovered", {
			afterStep,
			clicked: row.clicks > 0,
		});
	}
}

export async function markInvoiceRecovered(
	invoiceId: string,
	now: Date,
	deps: Pick<RecoveryDeps, "load" | "recover" | "track"> = liveRecoveryDeps(),
) {
	const row = await deps.load(invoiceId);
	if (row) await markRecovered(row, now, deps);
}

const idOf = (value: string | { id: string } | null | undefined) =>
	typeof value === "string" ? value : (value?.id ?? null);

export async function recordFailedPayment(
	invoice: Pick<
		Stripe.Invoice,
		| "id"
		| "customer"
		| "subscription"
		| "next_payment_attempt"
		| "created"
		| "status_transitions"
	>,
	userId: User.UserId,
	now: Date,
) {
	const customerId = idOf(invoice.customer);
	if (!customerId) return { sent: false, reason: "missing" } as const;

	if (invoice.next_payment_attempt === null) {
		await liveRecoveryDeps().close(invoice.id, now);
		return { sent: false, reason: "closed" } as const;
	}

	const firstFailedAt = new Date(
		(invoice.status_transitions?.finalized_at ?? invoice.created) * 1000,
	);
	await db()
		.insert(paymentRecoveries)
		.values({
			invoiceId: invoice.id,
			userId,
			customerId,
			subscriptionId: idOf(invoice.subscription),
			firstFailedAt,
			nextStepAt: firstFailedAt,
		})
		.onDuplicateKeyUpdate({ set: { invoiceId: invoice.id } });

	return advancePaymentRecovery(invoice.id, now);
}

export async function runPaymentRecoveryCron(now: Date) {
	const due = await db()
		.select({ invoiceId: paymentRecoveries.invoiceId })
		.from(paymentRecoveries)
		.where(lte(paymentRecoveries.nextStepAt, now))
		.orderBy(asc(paymentRecoveries.nextStepAt))
		.limit(CRON_BATCH);

	let sent = 0;
	let failed = 0;
	for (const { invoiceId } of due) {
		try {
			const outcome = await advancePaymentRecovery(invoiceId, now);
			if (outcome.sent) sent++;
		} catch (error) {
			failed++;
			console.error("Payment recovery step failed", {
				invoiceId,
				error: error instanceof Error ? error.message : String(error),
			});
			await db()
				.update(paymentRecoveries)
				.set({ nextStepAt: new Date(now.getTime() + CRON_RETRY_MS) })
				.where(
					and(
						eq(paymentRecoveries.invoiceId, invoiceId),
						isNotNull(paymentRecoveries.nextStepAt),
					),
				)
				.then(
					() => undefined,
					(deferError: unknown) =>
						console.error("Payment recovery retry not scheduled", {
							invoiceId,
							error:
								deferError instanceof Error
									? deferError.message
									: String(deferError),
						}),
				);
		}
	}
	return { processed: due.length, sent, failed };
}

export async function recordCardFixClick(
	userId: User.UserId,
	source: string,
	now: Date,
) {
	await db()
		.update(paymentRecoveries)
		.set({
			clicks: sql`${paymentRecoveries.clicks} + 1`,
			lastClickedAt: now,
		})
		.where(
			and(
				eq(paymentRecoveries.userId, userId),
				isNull(paymentRecoveries.recoveredAt),
				isNull(paymentRecoveries.closedAt),
			),
		);
	trackServerEvent(userId, "payment_recovery_card_link_clicked", { source });
}

export const updateCardUrl = (webUrl: string, source: string) =>
	`${webUrl}/login?${new URLSearchParams({
		next: `${UPDATE_CARD_PATH}?${new URLSearchParams({ from: source })}`,
	}).toString()}`;

// Stripe cancels the subscription at the last retry, and a canceled
// subscription cannot be revived by a new card. Send those customers to
// checkout on the plan and seats they had instead of a card form that
// leaves Pro off.
export async function lapsedPlanCheckoutPath(
	user: Pick<
		typeof users.$inferSelect,
		| "stripeCustomerId"
		| "stripeSubscriptionId"
		| "stripeSubscriptionStatus"
		| "thirdPartyStripeSubscriptionId"
	>,
): Promise<string | null> {
	if (!user.stripeCustomerId || !user.stripeSubscriptionId) return null;
	if (userIsPro(user)) return null;
	const subscription = await stripe().subscriptions.retrieve(
		user.stripeSubscriptionId,
	);
	if (subscription.status !== "canceled") return null;
	if (idOf(subscription.customer) !== user.stripeCustomerId) return null;
	const item = subscription.items.data[0];
	if (!item) return null;
	return checkoutPath({
		plan: item.price.recurring?.interval === "year" ? "yearly" : "monthly",
		seats: parseCheckoutSeats(item.quantity),
		source: "card_update",
	});
}

export type CardFixResult = "paid" | "declined" | "saved";

const isCardError = (error: unknown) =>
	typeof error === "object" &&
	error !== null &&
	"type" in error &&
	error.type === "StripeCardError";

export async function completeCardFix(
	user: Pick<
		typeof users.$inferSelect,
		"id" | "stripeCustomerId" | "stripeSubscriptionId"
	>,
	now: Date,
): Promise<CardFixResult> {
	const customerId = user.stripeCustomerId;
	if (!customerId) return "saved";
	const customer = await stripe().customers.retrieve(customerId);
	if (customer.deleted) return "saved";
	const paymentMethodId = idOf(
		customer.invoice_settings?.default_payment_method,
	);
	if (!paymentMethodId) return "saved";

	const pastDue = await stripe().subscriptions.list({
		customer: customerId,
		status: "past_due",
		limit: 10,
	});

	let result: CardFixResult = "saved";
	for (const subscription of pastDue.data) {
		const subscriptionCard = idOf(subscription.default_payment_method);
		if (subscriptionCard && subscriptionCard !== paymentMethodId) {
			await stripe().subscriptions.update(subscription.id, {
				default_payment_method: paymentMethodId,
			});
		}

		const invoiceId = idOf(subscription.latest_invoice);
		if (!invoiceId) continue;
		const invoice = await stripe().invoices.retrieve(invoiceId);
		if (invoice.status !== "open") continue;
		try {
			await stripe().invoices.pay(
				invoiceId,
				{ payment_method: paymentMethodId },
				{ idempotencyKey: `card-fix-${invoiceId}-${paymentMethodId}` },
			);
		} catch (error) {
			if (isCardError(error)) {
				result = "declined";
				continue;
			}
			const latest = await stripe().invoices.retrieve(invoiceId);
			if (latest.status !== "paid") throw error;
		}
		if (result !== "declined") result = "paid";
		await markInvoiceRecovered(invoiceId, now);

		if (subscription.id === user.stripeSubscriptionId) {
			const refreshed = await stripe().subscriptions.retrieve(subscription.id);
			await db()
				.update(users)
				.set({ stripeSubscriptionStatus: refreshed.status })
				.where(
					and(
						eq(users.id, user.id),
						eq(users.stripeSubscriptionId, subscription.id),
					),
				);
		}
	}
	return result;
}

const affectedRows = (result: unknown) => {
	const item = Array.isArray(result) ? result[0] : result;
	if (!item || typeof item !== "object" || !("affectedRows" in item)) return 0;
	return typeof item.affectedRows === "number" ? item.affectedRows : 0;
};

const rowColumns = {
	invoiceId: paymentRecoveries.invoiceId,
	userId: paymentRecoveries.userId,
	firstFailedAt: paymentRecoveries.firstFailedAt,
	firstSentAt: paymentRecoveries.firstSentAt,
	reminderSentAt: paymentRecoveries.reminderSentAt,
	finalSentAt: paymentRecoveries.finalSentAt,
	clicks: paymentRecoveries.clicks,
	recoveredAt: paymentRecoveries.recoveredAt,
	closedAt: paymentRecoveries.closedAt,
};

const RICHIE = "Richie from Cap <richie@send.cap.so>";

export const liveRecoveryDeps = (): RecoveryDeps => ({
	load: async (invoiceId) => {
		const [row] = await db()
			.select(rowColumns)
			.from(paymentRecoveries)
			.where(eq(paymentRecoveries.invoiceId, invoiceId))
			.limit(1);
		return row ?? null;
	},
	invoiceState: async (invoiceId) => {
		const invoice = await stripe()
			.invoices.retrieve(invoiceId, { expand: ["subscription"] })
			.catch((error: unknown) => {
				if (
					typeof error === "object" &&
					error !== null &&
					"code" in error &&
					error.code === "resource_missing"
				)
					return null;
				throw error;
			});
		if (!invoice) return "closed";
		if (invoice.status === "paid") return "paid";
		if (invoice.status !== "open") return "closed";
		const subscription = invoice.subscription;
		const status =
			typeof subscription === "object" && subscription
				? subscription.status
				: null;
		return status === "past_due" ? "open" : "closed";
	},
	claim: async (row, step, now) => {
		const result = await db()
			.update(paymentRecoveries)
			.set({ leaseUntil: new Date(now.getTime() + LEASE_MS) })
			.where(
				and(
					eq(paymentRecoveries.invoiceId, row.invoiceId),
					isNull(paymentRecoveries[STEP_COLUMN[step]]),
					isNull(paymentRecoveries.finalSentAt),
					isNull(paymentRecoveries.recoveredAt),
					isNull(paymentRecoveries.closedAt),
					or(
						isNull(paymentRecoveries.leaseUntil),
						lte(paymentRecoveries.leaseUntil, now),
					),
				),
			);
		return affectedRows(result) === 1;
	},
	markSent: async (row, step, now) => {
		const sent = { ...row, [STEP_COLUMN[step]]: now };
		await db()
			.update(paymentRecoveries)
			.set({
				[STEP_COLUMN[step]]: now,
				nextStepAt: nextDueAt(sent),
				leaseUntil: null,
			})
			.where(eq(paymentRecoveries.invoiceId, row.invoiceId));
	},
	release: async (row) => {
		await db()
			.update(paymentRecoveries)
			.set({ leaseUntil: null })
			.where(eq(paymentRecoveries.invoiceId, row.invoiceId));
	},
	reschedule: async (invoiceId, at) => {
		await db()
			.update(paymentRecoveries)
			.set({ nextStepAt: at })
			.where(eq(paymentRecoveries.invoiceId, invoiceId));
	},
	close: async (invoiceId, now) => {
		await db()
			.update(paymentRecoveries)
			.set({ closedAt: now, nextStepAt: null })
			.where(
				and(
					eq(paymentRecoveries.invoiceId, invoiceId),
					isNull(paymentRecoveries.recoveredAt),
					isNull(paymentRecoveries.closedAt),
				),
			);
	},
	recover: async (row, afterStep, now) => {
		const result = await db()
			.update(paymentRecoveries)
			.set({
				recoveredAt: now,
				recoveredAfterStep: afterStep,
				nextStepAt: null,
			})
			.where(
				and(
					eq(paymentRecoveries.invoiceId, row.invoiceId),
					isNull(paymentRecoveries.recoveredAt),
				),
			);
		return affectedRows(result) === 1;
	},
	recipient: async (userId) => {
		const [user] = await db()
			.select({ email: users.email, name: users.name })
			.from(users)
			.where(eq(users.id, userId as User.UserId))
			.limit(1);
		if (!user?.email) return null;
		return {
			email: user.email,
			firstName: greetingFirstName(user.name),
		};
	},
	send: async ({ invoiceId, step, recipient }) => {
		const result = await sendEmail({
			email: recipient.email,
			subject: paymentRecoverySubject(step),
			fromOverride: buildEnv.NEXT_PUBLIC_IS_CAP === "true" ? RICHIE : undefined,
			idempotencyKey: `payment-recovery/${invoiceId}/${step}`,
			react: PaymentRecovery({
				email: recipient.email,
				firstName: recipient.firstName,
				updateCardUrl: updateCardUrl(serverEnv().WEB_URL, step),
				step,
			}),
		});
		if (result?.error?.name === "email_not_configured") return "unavailable";
		if (result?.error) throw new Error(result.error.message);
		return "sent";
	},
	track: trackServerEvent,
});
