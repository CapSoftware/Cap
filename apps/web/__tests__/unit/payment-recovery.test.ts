import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => {
	const updateWhere = vi.fn().mockResolvedValue([{ affectedRows: 1 }]);
	const updateSet = vi.fn(() => ({ where: updateWhere }));
	const limit = vi.fn().mockResolvedValue([]);
	const dueLimit = vi.fn().mockResolvedValue([]);
	return {
		updateWhere,
		updateSet,
		limit,
		dueLimit,
		db: {
			update: vi.fn(() => ({ set: updateSet })),
			select: vi.fn(() => ({
				from: () => ({
					where: () => ({ limit, orderBy: () => ({ limit: dueLimit }) }),
				}),
			})),
		},
		stripe: {
			customers: { retrieve: vi.fn() },
			subscriptions: {
				list: vi.fn(),
				update: vi.fn(),
				retrieve: vi.fn(),
			},
			invoices: { retrieve: vi.fn(), pay: vi.fn() },
		},
		track: vi.fn(),
	};
});

vi.mock("@cap/database", () => ({ db: () => mocks.db }));
vi.mock("@cap/database/emails/config", () => ({ sendEmail: vi.fn() }));
vi.mock("@cap/env", () => ({
	buildEnv: {},
	serverEnv: () => ({ WEB_URL: "https://cap.test" }),
}));
vi.mock("@cap/utils", () => ({ stripe: () => mocks.stripe }));
vi.mock("@/lib/server-analytics", () => ({ trackServerEvent: mocks.track }));

import {
	advancePaymentRecovery,
	cardUpdateTokenMatches,
	completeCardFix,
	dueStep,
	FINAL_AFTER_MS,
	liveRecoveryDeps,
	markInvoiceRecovered,
	nextDueAt,
	REMINDER_AFTER_MS,
	RETRY_WINDOW_MS,
	type RecoveryDeps,
	type RecoveryRow,
	runPaymentRecoveryCron,
	updateCardUrl,
} from "@/lib/billing/payment-recovery";

const DAY = 24 * 60 * 60 * 1000;
const FIRST = new Date("2026-12-01T10:00:00Z");
const at = (days: number) => new Date(FIRST.getTime() + days * DAY);

const row = (overrides: Partial<RecoveryRow> = {}): RecoveryRow => ({
	invoiceId: "in_1",
	userId: "user-1",
	firstFailedAt: FIRST,
	firstSentAt: null,
	reminderSentAt: null,
	finalSentAt: null,
	clicks: 0,
	recoveredAt: null,
	closedAt: null,
	...overrides,
});

function fakeDeps(
	current: RecoveryRow | null,
	overrides: Partial<RecoveryDeps> = {},
) {
	return {
		load: vi.fn().mockResolvedValue(current),
		invoiceState: vi.fn().mockResolvedValue("open"),
		claim: vi.fn().mockResolvedValue(true),
		markSent: vi.fn().mockResolvedValue(undefined),
		release: vi.fn().mockResolvedValue(undefined),
		reschedule: vi.fn().mockResolvedValue(undefined),
		close: vi.fn().mockResolvedValue(undefined),
		recover: vi.fn().mockResolvedValue(true),
		recipient: vi
			.fn()
			.mockResolvedValue({ email: "owner@example.com", firstName: "Sam" }),
		send: vi.fn().mockResolvedValue("sent"),
		track: vi.fn(),
		...overrides,
	} satisfies RecoveryDeps;
}

describe("payment recovery schedule", () => {
	it("walks first, reminder and final across the retry window", () => {
		expect(REMINDER_AFTER_MS).toBe(3 * DAY);
		expect(FINAL_AFTER_MS).toBe(13 * DAY);
		expect(RETRY_WINDOW_MS).toBe(14 * DAY);

		expect(dueStep(row(), at(0))).toBe("first");
		const afterFirst = row({ firstSentAt: at(0) });
		expect(dueStep(afterFirst, at(2.9))).toBeNull();
		expect(dueStep(afterFirst, at(3))).toBe("reminder");
		const afterReminder = row({ firstSentAt: at(0), reminderSentAt: at(3) });
		expect(dueStep(afterReminder, at(12.9))).toBeNull();
		expect(dueStep(afterReminder, at(13))).toBe("final");
		const afterFinal = row({ ...afterReminder, finalSentAt: at(13) });
		expect(dueStep(afterFinal, at(13.5))).toBeNull();
	});

	it("never sends a step after the window or once the invoice settles", () => {
		expect(dueStep(row(), at(14))).toBeNull();
		expect(dueStep(row({ recoveredAt: at(1) }), at(3))).toBeNull();
		expect(dueStep(row({ closedAt: at(1) }), at(3))).toBeNull();
	});

	it("starts late invoices at the step that is due instead of replaying earlier ones", () => {
		expect(dueStep(row(), at(5))).toBe("reminder");
		expect(dueStep(row(), at(13.5))).toBe("final");
	});

	it("schedules the next step from the first failure", () => {
		expect(nextDueAt(row())).toEqual(FIRST);
		expect(nextDueAt(row({ firstSentAt: at(0) }))).toEqual(at(3));
		expect(
			nextDueAt(row({ firstSentAt: at(0), reminderSentAt: at(3) })),
		).toEqual(at(13));
		expect(nextDueAt(row({ finalSentAt: at(13) }))).toBeNull();
		expect(nextDueAt(row({ recoveredAt: at(2) }))).toBeNull();
	});

	it("links through sign-in to the card update route", () => {
		const url = new URL(updateCardUrl("https://cap.test", "reminder"));
		expect(url.pathname).toBe("/login");
		expect(url.searchParams.get("next")).toBe(
			"/api/billing/update-card?from=reminder",
		);
	});
});

describe("advancePaymentRecovery", () => {
	it("sends the due step once and tracks it", async () => {
		const deps = fakeDeps(row());

		const outcome = await advancePaymentRecovery("in_1", at(0), deps);

		expect(outcome).toEqual({ sent: true, step: "first" });
		expect(deps.claim).toHaveBeenCalledWith(row(), "first", at(0));
		expect(deps.markSent).toHaveBeenCalledWith(row(), "first", at(0));
		expect(deps.send).toHaveBeenCalledWith({
			invoiceId: "in_1",
			step: "first",
			recipient: { email: "owner@example.com", firstName: "Sam" },
		});
		expect(deps.track).toHaveBeenCalledWith(
			"user-1",
			"payment_recovery_email_sent",
			{ step: "first" },
		);
	});

	it("does not send again when another delivery already claimed the step", async () => {
		const deps = fakeDeps(row(), { claim: vi.fn().mockResolvedValue(false) });

		const outcome = await advancePaymentRecovery("in_1", at(0), deps);

		expect(outcome).toEqual({ sent: false, reason: "claimed" });
		expect(deps.send).not.toHaveBeenCalled();
	});

	it("stops and records the recovery when the invoice was paid", async () => {
		const current = row({ firstSentAt: at(0), clicks: 1 });
		const deps = fakeDeps(current, {
			invoiceState: vi.fn().mockResolvedValue("paid"),
		});

		const outcome = await advancePaymentRecovery("in_1", at(3), deps);

		expect(outcome).toEqual({ sent: false, reason: "recovered" });
		expect(deps.send).not.toHaveBeenCalled();
		expect(deps.recover).toHaveBeenCalledWith(current, "first", at(3));
		expect(deps.track).toHaveBeenCalledWith(
			"user-1",
			"payment_recovery_invoice_recovered",
			{ afterStep: "first", clicked: true },
		);
	});

	it("closes without sending when the subscription is no longer past due", async () => {
		const deps = fakeDeps(row({ firstSentAt: at(0) }), {
			invoiceState: vi.fn().mockResolvedValue("closed"),
		});

		const outcome = await advancePaymentRecovery("in_1", at(3), deps);

		expect(outcome).toEqual({ sent: false, reason: "closed" });
		expect(deps.close).toHaveBeenCalledWith("in_1", at(3));
		expect(deps.send).not.toHaveBeenCalled();
	});

	it("closes rows whose retry window has passed", async () => {
		const deps = fakeDeps(row({ firstSentAt: at(0), reminderSentAt: at(3) }));

		const outcome = await advancePaymentRecovery("in_1", at(14.2), deps);

		expect(outcome).toEqual({ sent: false, reason: "closed" });
		expect(deps.invoiceState).not.toHaveBeenCalled();
		expect(deps.send).not.toHaveBeenCalled();
	});

	it("only marks a step sent after the provider accepted it", async () => {
		const order: string[] = [];
		const deps = fakeDeps(row(), {
			claim: vi.fn(async () => {
				order.push("claim");
				return true;
			}),
			send: vi.fn(async () => {
				order.push("send");
				return "sent" as const;
			}),
			markSent: vi.fn(async () => {
				order.push("markSent");
			}),
		});

		await advancePaymentRecovery("in_1", at(0), deps);

		expect(order).toEqual(["claim", "send", "markSent"]);
	});

	it("releases the claim when sending fails so a retry can send it", async () => {
		const failure = new Error("send failed");
		const deps = fakeDeps(row(), {
			send: vi.fn().mockRejectedValue(failure),
		});

		await expect(advancePaymentRecovery("in_1", at(0), deps)).rejects.toBe(
			failure,
		);
		expect(deps.release).toHaveBeenCalledWith(row());
		expect(deps.markSent).not.toHaveBeenCalled();
		expect(deps.track).not.toHaveBeenCalled();
	});

	it("releases the claim when email is not configured", async () => {
		const deps = fakeDeps(row(), {
			send: vi.fn().mockResolvedValue("unavailable"),
		});

		const outcome = await advancePaymentRecovery("in_1", at(0), deps);

		expect(outcome).toEqual({ sent: false, reason: "unavailable" });
		expect(deps.release).toHaveBeenCalledWith(row());
		expect(deps.markSent).not.toHaveBeenCalled();
	});

	it("records which step a paid invoice was recovered after", async () => {
		const current = row({ firstSentAt: at(0), reminderSentAt: at(3) });
		const deps = fakeDeps(current);

		await markInvoiceRecovered("in_1", at(4), deps);

		expect(deps.recover).toHaveBeenCalledWith(current, "reminder", at(4));
	});

	it("does not count a recovery twice", async () => {
		const deps = fakeDeps(row({ recoveredAt: at(1) }));

		await markInvoiceRecovered("in_1", at(4), deps);

		expect(deps.recover).not.toHaveBeenCalled();
		expect(deps.track).not.toHaveBeenCalled();
	});
});

describe("completeCardFix", () => {
	const user = {
		id: "user-1",
		stripeCustomerId: "cus_1",
		stripeSubscriptionId: "sub_1",
	} as Parameters<typeof completeCardFix>[0];

	beforeEach(() => {
		vi.clearAllMocks();
		mocks.limit.mockResolvedValue([]);
		mocks.stripe.customers.retrieve.mockResolvedValue({
			id: "cus_1",
			invoice_settings: { default_payment_method: "pm_new" },
		});
		mocks.stripe.subscriptions.list.mockResolvedValue({
			data: [
				{
					id: "sub_1",
					default_payment_method: "pm_old",
					latest_invoice: "in_1",
				},
			],
		});
		mocks.stripe.invoices.retrieve.mockResolvedValue({
			id: "in_1",
			status: "open",
		});
		mocks.stripe.invoices.pay.mockResolvedValue({ id: "in_1", status: "paid" });
		mocks.stripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			status: "active",
		});
	});

	it("moves the subscription to the new card and pays the open invoice once", async () => {
		const result = await completeCardFix(user, at(1));

		expect(result).toBe("paid");
		expect(mocks.stripe.subscriptions.list).toHaveBeenCalledWith({
			customer: "cus_1",
			status: "past_due",
			limit: 10,
		});
		expect(mocks.stripe.subscriptions.update).toHaveBeenCalledWith("sub_1", {
			default_payment_method: "pm_new",
		});
		expect(mocks.stripe.invoices.pay).toHaveBeenCalledWith(
			"in_1",
			{ payment_method: "pm_new" },
			{ idempotencyKey: "card-fix-in_1-pm_new" },
		);
		expect(mocks.updateSet).toHaveBeenCalledWith({
			stripeSubscriptionStatus: "active",
		});
	});

	it("leaves a subscription that already uses the new card alone", async () => {
		mocks.stripe.subscriptions.list.mockResolvedValue({
			data: [
				{
					id: "sub_1",
					default_payment_method: "pm_new",
					latest_invoice: "in_1",
				},
			],
		});

		await completeCardFix(user, at(1));

		expect(mocks.stripe.subscriptions.update).not.toHaveBeenCalled();
	});

	it("reports a decline without throwing", async () => {
		mocks.stripe.invoices.pay.mockRejectedValue({
			type: "StripeCardError",
			code: "card_declined",
		});

		const result = await completeCardFix(user, at(1));

		expect(result).toBe("declined");
		expect(mocks.updateSet).not.toHaveBeenCalled();
	});

	it("treats an invoice Stripe already collected as paid", async () => {
		mocks.stripe.invoices.pay.mockRejectedValue({
			type: "StripeInvalidRequestError",
			message: "Invoice is already paid",
		});
		mocks.stripe.invoices.retrieve
			.mockResolvedValueOnce({ id: "in_1", status: "open" })
			.mockResolvedValueOnce({ id: "in_1", status: "paid" });

		expect(await completeCardFix(user, at(1))).toBe("paid");
	});

	it("rethrows other Stripe errors when the invoice is still open", async () => {
		const failure = { type: "StripeAPIError", message: "boom" };
		mocks.stripe.invoices.pay.mockRejectedValue(failure);

		await expect(completeCardFix(user, at(1))).rejects.toBe(failure);
	});

	it("does nothing when no new card was saved", async () => {
		mocks.stripe.customers.retrieve.mockResolvedValue({
			id: "cus_1",
			invoice_settings: { default_payment_method: null },
		});

		expect(await completeCardFix(user, at(1))).toBe("saved");
		expect(mocks.stripe.subscriptions.list).not.toHaveBeenCalled();
		expect(mocks.stripe.invoices.pay).not.toHaveBeenCalled();
	});

	it("only touches the signed-in user's own customer", async () => {
		await completeCardFix(
			{ ...user, stripeCustomerId: null } as Parameters<
				typeof completeCardFix
			>[0],
			at(1),
		);

		expect(mocks.stripe.customers.retrieve).not.toHaveBeenCalled();
	});
});

describe("invoice state", () => {
	beforeEach(() => {
		vi.clearAllMocks();
	});

	it("is open only while the subscription is past due", async () => {
		const state = liveRecoveryDeps().invoiceState;
		mocks.stripe.invoices.retrieve.mockResolvedValueOnce({
			status: "open",
			subscription: { status: "past_due" },
		});
		expect(await state("in_1")).toBe("open");
		mocks.stripe.invoices.retrieve.mockResolvedValueOnce({
			status: "open",
			subscription: { status: "canceled" },
		});
		expect(await state("in_1")).toBe("closed");
		mocks.stripe.invoices.retrieve.mockResolvedValueOnce({ status: "paid" });
		expect(await state("in_1")).toBe("paid");
		mocks.stripe.invoices.retrieve.mockResolvedValueOnce({ status: "void" });
		expect(await state("in_1")).toBe("closed");
	});

	it("closes invoices Stripe no longer has instead of failing every run", async () => {
		mocks.stripe.invoices.retrieve.mockRejectedValueOnce({
			type: "StripeInvalidRequestError",
			code: "resource_missing",
		});
		expect(await liveRecoveryDeps().invoiceState("in_gone")).toBe("closed");
	});

	it("rethrows other Stripe failures so the step is retried", async () => {
		const failure = { type: "StripeConnectionError" };
		mocks.stripe.invoices.retrieve.mockRejectedValueOnce(failure);
		await expect(liveRecoveryDeps().invoiceState("in_1")).rejects.toBe(failure);
	});
});

describe("runPaymentRecoveryCron", () => {
	beforeEach(() => {
		vi.clearAllMocks();
	});

	it("pushes a failing row back an hour so it cannot hold up newer invoices", async () => {
		mocks.updateWhere.mockResolvedValue([{ affectedRows: 1 }]);
		mocks.dueLimit.mockResolvedValueOnce([{ invoiceId: "in_stuck" }]);
		mocks.limit.mockRejectedValueOnce(new Error("database unavailable"));

		const result = await runPaymentRecoveryCron(at(0));

		expect(result).toEqual({ processed: 1, sent: 0, failed: 1 });
		expect(mocks.updateSet).toHaveBeenCalledWith({
			nextStepAt: new Date(at(0).getTime() + 60 * 60 * 1000),
		});
	});
});

describe("card update token", () => {
	it("only accepts the exact token from the card update cookie", () => {
		expect(cardUpdateTokenMatches("abc123", "abc123")).toBe(true);
		expect(cardUpdateTokenMatches("abc123", "abc124")).toBe(false);
		expect(cardUpdateTokenMatches("abc", "abc123")).toBe(false);
		expect(cardUpdateTokenMatches("abc123", undefined)).toBe(false);
		expect(cardUpdateTokenMatches(null, "abc123")).toBe(false);
		expect(cardUpdateTokenMatches("", "")).toBe(false);
	});
});
