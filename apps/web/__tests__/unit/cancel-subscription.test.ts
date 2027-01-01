import { getCurrentUser } from "@cap/database/auth/session";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mockDb = {
	select: vi.fn(),
	from: vi.fn(),
	where: vi.fn(),
	limit: vi.fn(),
};

const mockStripe = {
	subscriptions: { retrieve: vi.fn(), update: vi.fn(), cancel: vi.fn() },
	invoices: {
		list: vi.fn(),
		update: vi.fn(),
		voidInvoice: vi.fn(),
		retrieve: vi.fn(),
	},
};

vi.mock("@cap/database", () => ({ db: () => mockDb }));
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: vi.fn() }));
vi.mock("@cap/database/emails/config", () => ({ sendEmail: vi.fn() }));
vi.mock("@cap/database/emails/feedback", () => ({ Feedback: vi.fn() }));
vi.mock("@cap/database/schema", () => ({
	organizationMembers: {},
	organizations: {},
	subscriptionRetention: {},
	users: {
		id: "userId",
		stripeCustomerId: "stripeCustomerId",
		stripeSubscriptionId: "stripeSubscriptionId",
	},
}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: true },
	serverEnv: () => ({ VERCEL_ENV: "production", CAP_CANCEL_FLOW: true }),
}));
vi.mock("@cap/utils", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@cap/utils")>();
	return { ...actual, stripe: () => mockStripe };
});
const revalidatePathMock = vi.fn();
vi.mock("next/cache", () => ({ revalidatePath: revalidatePathMock }));
vi.mock("next/headers", () => ({ headers: vi.fn() }));
vi.mock("@/lib/free-plan-impact", () => ({
	countVideosLockedOnFreePlan: vi.fn(),
}));
vi.mock("@/lib/paused-plan", () => ({
	recordPauseFromStripe: vi.fn(),
	savePause: vi.fn(),
}));
const isRateLimitedMock = vi.fn();
vi.mock("@/lib/rate-limit", () => ({
	isRateLimited: isRateLimitedMock,
	RATE_LIMIT_IDS: { CHECKOUT: "rl_checkout", DESKTOP_FEEDBACK: "rl_feedback" },
}));

const mockGetCurrentUser = getCurrentUser as ReturnType<typeof vi.fn>;

function subscription(overrides: Record<string, unknown> = {}) {
	return {
		id: "sub_1",
		customer: "cus_1",
		status: "active",
		cancel_at_period_end: false,
		metadata: {},
		items: {
			data: [
				{
					id: "si_1",
					quantity: 1,
					price: { id: "price_monthly", recurring: { interval: "month" } },
				},
			],
		},
		...overrides,
	};
}

const MARKED = {
	id: "in_open_renewal",
	metadata: { cap_void_on_cancel: "true" },
};

function setup(sub = subscription()) {
	mockGetCurrentUser.mockResolvedValue({ id: "user_1" });
	mockDb.select.mockReturnValue(mockDb);
	mockDb.from.mockReturnValue(mockDb);
	mockDb.where.mockReturnValue(mockDb);
	mockDb.limit.mockResolvedValue([
		{ stripeSubscriptionId: "sub_1", stripeCustomerId: "cus_1" },
	]);
	mockStripe.subscriptions.retrieve.mockResolvedValue(sub);
	mockStripe.subscriptions.cancel.mockResolvedValue({
		...sub,
		status: "canceled",
	});
	// Stripe returns the invoice with the marker once it has been set.
	mockStripe.invoices.list
		.mockResolvedValueOnce({ data: [{ id: "in_open_renewal", metadata: {} }] })
		.mockResolvedValue({ data: [MARKED] });
	mockStripe.invoices.retrieve.mockResolvedValue({
		id: "in_open_renewal",
		status: "open",
	});
	isRateLimitedMock.mockResolvedValue(false);
}

describe("cancelSubscription", () => {
	beforeEach(() => {
		vi.clearAllMocks();
	});

	it("ends a past-due plan now and voids its open renewal, with no card", async () => {
		setup(subscription({ status: "past_due" }));
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({
			reason: "unused",
			comment: "  done  ",
		});

		expect(result).toEqual({ ok: true, endedNow: true, invoiceVoided: true });
		// The plan itself is never updated, so no subscription.updated event
		// with the old past_due status can land after the deleted one.
		expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
		expect(mockStripe.invoices.update).toHaveBeenCalledWith("in_open_renewal", {
			metadata: { cap_void_on_cancel: "true" },
		});
		expect(mockStripe.subscriptions.cancel).toHaveBeenCalledWith("sub_1", {
			cancellation_details: { feedback: "unused", comment: "done" },
			invoice_now: false,
			prorate: false,
		});
		const [flaggedAt] = mockStripe.invoices.update.mock.invocationCallOrder;
		const [canceledAt] =
			mockStripe.subscriptions.cancel.mock.invocationCallOrder;
		expect(flaggedAt).toBeLessThan(canceledAt ?? 0);
		expect(mockStripe.invoices.list).toHaveBeenCalledWith({
			subscription: "sub_1",
			status: "open",
			limit: 100,
		});
		expect(mockStripe.invoices.voidInvoice).toHaveBeenCalledWith(
			"in_open_renewal",
		);
	});

	it("ends a past-due plan that was already set to end at period end", async () => {
		setup(subscription({ status: "past_due", cancel_at_period_end: true }));
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({ reason: "other" });

		expect(result).toEqual({ ok: true, endedNow: true, invoiceVoided: true });
		expect(mockStripe.subscriptions.cancel).toHaveBeenCalledTimes(1);
		expect(mockStripe.invoices.voidInvoice).toHaveBeenCalledTimes(1);
	});

	it("does not claim the invoice was voided when the void fails", async () => {
		setup(subscription({ status: "past_due" }));
		mockStripe.invoices.voidInvoice.mockRejectedValueOnce(new Error("down"));
		const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({ reason: "unused" });

		expect(result).toEqual({
			ok: true,
			endedNow: true,
			invoiceVoided: false,
		});
		expect(mockStripe.invoices.update).toHaveBeenCalledTimes(1);
		expect(mockStripe.subscriptions.cancel).toHaveBeenCalledTimes(1);
		errorSpy.mockRestore();
	});

	it("counts an invoice another caller already voided as voided", async () => {
		setup(subscription({ status: "past_due" }));
		mockStripe.invoices.voidInvoice.mockRejectedValueOnce(
			new Error("not open"),
		);
		mockStripe.invoices.retrieve.mockResolvedValueOnce({
			id: "in_open_renewal",
			status: "void",
		});
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({ reason: "unused" });

		expect(result).toEqual({ ok: true, endedNow: true, invoiceVoided: true });
	});

	it("does not cancel when the void marker cannot be saved", async () => {
		setup(subscription({ status: "past_due" }));
		mockStripe.invoices.update.mockRejectedValueOnce(new Error("down"));
		const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({ reason: "unused" });

		expect(result.ok).toBe(false);
		expect(mockStripe.subscriptions.cancel).not.toHaveBeenCalled();
		expect(mockStripe.invoices.voidInvoice).not.toHaveBeenCalled();
		errorSpy.mockRestore();
	});

	it("finishes voiding on a retry after the plan already ended", async () => {
		setup(
			subscription({
				status: "canceled",
				cancellation_details: { reason: "cancellation_requested" },
			}),
		);
		mockStripe.invoices.list.mockReset().mockResolvedValue({ data: [MARKED] });
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({ reason: "unused" });

		expect(result).toEqual({ ok: true, endedNow: true, invoiceVoided: true });
		expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
		expect(mockStripe.subscriptions.cancel).not.toHaveBeenCalled();
		expect(mockStripe.invoices.voidInvoice).toHaveBeenCalledWith(
			"in_open_renewal",
		);
	});

	it("succeeds on a retry after the renewal was already voided", async () => {
		setup(
			subscription({
				status: "canceled",
				cancellation_details: { reason: "cancellation_requested" },
			}),
		);
		mockStripe.invoices.list
			.mockReset()
			.mockImplementation(async (params: { status?: string }) => ({
				data:
					params.status === "open"
						? []
						: [
								{ ...MARKED, status: "void" },
								{ id: "in_paid", metadata: {} },
							],
			}));
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({ reason: "unused" });

		expect(result).toEqual({ ok: true, endedNow: true, invoiceVoided: true });
		expect(mockStripe.invoices.list).toHaveBeenCalledWith({
			subscription: "sub_1",
			limit: 100,
		});
		expect(mockStripe.invoices.voidInvoice).not.toHaveBeenCalled();
		expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
		expect(mockStripe.subscriptions.cancel).not.toHaveBeenCalled();
		expect(revalidatePathMock).toHaveBeenCalledWith("/dashboard", "layout");
	});

	it("still refuses a canceled plan with no marked invoices", async () => {
		setup(
			subscription({
				status: "canceled",
				cancellation_details: { reason: "cancellation_requested" },
			}),
		);
		mockStripe.invoices.list.mockReset().mockResolvedValue({
			data: [{ id: "in_paid", status: "paid", metadata: {} }],
		});
		const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({ reason: "unused" });

		expect(result).toEqual({
			ok: false,
			message: "This plan can't be canceled here. Use Manage billing instead.",
		});
		expect(mockStripe.invoices.list).toHaveBeenCalledTimes(2);
		expect(mockStripe.invoices.voidInvoice).not.toHaveBeenCalled();
		expect(revalidatePathMock).not.toHaveBeenCalled();
		errorSpy.mockRestore();
	});

	it("does not mark an invoice again on a retry", async () => {
		setup(subscription({ status: "past_due" }));
		mockStripe.invoices.list.mockReset().mockResolvedValue({ data: [MARKED] });
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({ reason: "unused" });

		expect(result).toEqual({ ok: true, endedNow: true, invoiceVoided: true });
		expect(mockStripe.invoices.update).not.toHaveBeenCalled();
		expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
		expect(mockStripe.subscriptions.cancel).toHaveBeenCalledTimes(1);
		expect(mockStripe.invoices.voidInvoice).toHaveBeenCalledTimes(1);
	});

	it("does not void an open invoice it did not mark", async () => {
		setup(
			subscription({
				status: "canceled",
				cancellation_details: { reason: "cancellation_requested" },
			}),
		);
		mockStripe.invoices.list
			.mockReset()
			.mockResolvedValue({ data: [{ id: "in_other", metadata: {} }] });
		const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({ reason: "unused" });

		expect(result.ok).toBe(false);
		expect(mockStripe.invoices.voidInvoice).not.toHaveBeenCalled();
		errorSpy.mockRestore();
	});

	it("leaves invoices alone on a plan that ended outside the cancel flow", async () => {
		setup(
			subscription({
				status: "canceled",
				cancellation_details: { reason: "payment_failed" },
			}),
		);
		const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({ reason: "unused" });

		expect(result.ok).toBe(false);
		expect(mockStripe.invoices.list).not.toHaveBeenCalled();
		expect(mockStripe.invoices.voidInvoice).not.toHaveBeenCalled();
		errorSpy.mockRestore();
	});

	it("keeps paid plans canceling at period end without touching invoices", async () => {
		setup();
		const { cancelSubscription } = await import(
			"@/actions/billing/cancel-flow"
		);

		const result = await cancelSubscription({ reason: "too_expensive" });

		expect(result).toEqual({ ok: true, endedNow: false });
		expect(mockStripe.subscriptions.update).toHaveBeenCalledWith("sub_1", {
			cancel_at_period_end: true,
			cancellation_details: { feedback: "too_expensive" },
		});
		expect(mockStripe.subscriptions.cancel).not.toHaveBeenCalled();
		expect(mockStripe.invoices.list).not.toHaveBeenCalled();
	});
});
