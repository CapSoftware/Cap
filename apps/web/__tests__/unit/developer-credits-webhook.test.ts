import { beforeEach, describe, expect, it, vi } from "vitest";

const mockDbChain = {
	select: vi.fn(),
	from: vi.fn(),
	where: vi.fn(),
	limit: vi.fn(),
	insert: vi.fn(),
	update: vi.fn(),
	set: vi.fn(),
	values: vi.fn(),
};

function resetDbChain() {
	for (const key of Object.keys(mockDbChain)) {
		const fn = mockDbChain[key as keyof typeof mockDbChain];
		fn.mockClear();
	}
	mockDbChain.select.mockReturnValue(mockDbChain);
	mockDbChain.from.mockReturnValue(mockDbChain);
	mockDbChain.where.mockReturnValue(mockDbChain);
	mockDbChain.limit.mockReturnValue(Promise.resolve([]));
	mockDbChain.insert.mockReturnValue(mockDbChain);
	mockDbChain.update.mockReturnValue(mockDbChain);
	mockDbChain.set.mockReturnValue(mockDbChain);
	mockDbChain.values.mockReturnValue(Promise.resolve());
}

vi.mock("@cap/database", () => ({
	db: () => mockDbChain,
}));

vi.mock("@cap/database/helpers", () => ({
	nanoId: vi.fn(() => "test-nano-id"),
}));

vi.mock("@cap/database/schema", () => ({
	developerCreditTransactions: {
		id: "id",
		accountId: "accountId",
		referenceId: "referenceId",
		referenceType: "referenceType",
	},
	users: { id: "id", email: "email" },
}));

vi.mock("@cap/env", () => ({
	buildEnv: {},
	serverEnv: () => ({
		STRIPE_WEBHOOK_SECRET: "whsec_test",
	}),
}));

const mockAddCredits = vi.fn();
vi.mock("@/lib/developer-credits", () => ({
	addCreditsToAccount: (...args: unknown[]) => mockAddCredits(...args),
}));

const mockSaveCard = vi.fn();
const mockSettleAutoTopUp = vi.fn();
vi.mock("@/lib/infra-auto-top-up", () => ({
	saveCardFromCheckout: (...args: unknown[]) => mockSaveCard(...args),
	settleAutoTopUpPaymentIntent: (...args: unknown[]) =>
		mockSettleAutoTopUp(...args),
}));

const mockReverseRefund = vi.fn();
const mockReverseDispute = vi.fn();
vi.mock("@/lib/infra-credit-reversal", () => ({
	reverseRefundedCharge: (...args: unknown[]) => mockReverseRefund(...args),
	reverseDisputedPayment: (...args: unknown[]) => mockReverseDispute(...args),
	awaitsCreditGrant: (results: unknown) =>
		[results]
			.flat()
			.some(
				(result) => (result as { state?: string })?.state === "grant_pending",
			),
}));

const mockRevokeProGift = vi.fn();
vi.mock("@/lib/checkout/pro-gift-server", () => ({
	emailProGiftLinks: vi.fn(),
	recordProGiftClaim: vi.fn(),
	revokeProGift: (...args: unknown[]) => mockRevokeProGift(...args),
}));

vi.mock("@cap/web-domain", () => ({
	Organisation: { OrganisationId: { make: (v: string) => v } },
	User: { UserId: { make: (v: string) => v } },
}));

const mockStripe = {
	webhooks: {
		constructEvent: vi.fn(),
	},
	customers: {
		retrieve: vi.fn(),
	},
	subscriptions: {
		retrieve: vi.fn(),
		list: vi.fn(),
	},
};

vi.mock("@cap/utils", () => ({
	stripe: () => mockStripe,
}));

vi.mock("@/lib/sso/billing", () => ({
	attachSsoCheckout: vi.fn(),
	getSsoBillingForSubscription: vi.fn(),
	syncSsoSubscription: vi.fn(),
}));

vi.mock("drizzle-orm", () => ({
	and: vi.fn((...args: unknown[]) => args),
	eq: vi.fn((a: unknown, b: unknown) => ({ eq: [a, b] })),
}));

vi.mock("@/lib/server-analytics", () => ({
	trackServerEvent: vi.fn().mockResolvedValue(undefined),
}));

function makeWebhookRequest(body = "{}") {
	return new Request("https://cap.test/api/webhooks/stripe", {
		method: "POST",
		headers: {
			"Content-Type": "application/json",
			"Stripe-Signature": "sig_test",
		},
		body,
	});
}

function makeCheckoutSession(overrides: Record<string, unknown> = {}) {
	return {
		id: "cs_test_123",
		customer: "cus_test",
		subscription: null,
		// Real Stripe `checkout.session.completed` events for a successful
		// (synchronous) card payment carry payment_status: "paid"; the webhook
		// only grants credits when paid.
		payment_status: "paid",
		payment_intent: "pi_test_abc",
		metadata: {
			type: "developer_credits",
			appId: "app-456",
			accountId: "account-001",
			amountCents: "2500",
			userId: "user-123",
		},
		customer_details: { email: "test@example.com" },
		...overrides,
	};
}

describe("Stripe webhook — developer credits", () => {
	let POST: typeof import("@/app/api/webhooks/stripe/route").POST;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetDbChain();
		mockAddCredits.mockResolvedValue(250000);
		const mod = await import("@/app/api/webhooks/stripe/route");
		POST = mod.POST;
	});

	it("returns 400 when signature is missing", async () => {
		const req = new Request("https://cap.test/api/webhooks/stripe", {
			method: "POST",
			body: "{}",
		});
		const res = await POST(req);
		expect(res.status).toBe(400);
	});

	it("returns 400 when constructEvent throws", async () => {
		mockStripe.webhooks.constructEvent.mockImplementation(() => {
			throw new Error("Invalid signature");
		});
		const res = await POST(makeWebhookRequest());
		expect(res.status).toBe(400);
		const text = await res.text();
		expect(text).toContain("Invalid signature");
	});

	it("adds credits on valid developer_credits checkout", async () => {
		const session = makeCheckoutSession();
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});
		mockDbChain.limit.mockResolvedValueOnce([]);

		const res = await POST(makeWebhookRequest());
		expect(res.status).toBe(200);
		expect(mockAddCredits).toHaveBeenCalledWith({
			accountId: "account-001",
			amountCents: 2500,
			referenceId: "pi_test_abc",
			referenceType: "stripe_payment_intent",
			metadata: {
				amountCents: 2500,
				stripeSessionId: "cs_test_123",
			},
		});
	});

	it("converts amountCents from string to number", async () => {
		const session = makeCheckoutSession({
			metadata: {
				type: "developer_credits",
				appId: "app-456",
				accountId: "account-001",
				amountCents: "5000",
				userId: "user-123",
			},
		});
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});
		mockDbChain.limit.mockResolvedValueOnce([]);

		await POST(makeWebhookRequest());
		expect(mockAddCredits).toHaveBeenCalledWith(
			expect.objectContaining({ amountCents: 5000 }),
		);
	});

	it("does not grant credits when payment_status is not paid", async () => {
		const session = makeCheckoutSession({ payment_status: "unpaid" });
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});
		mockDbChain.limit.mockResolvedValueOnce([]);

		const res = await POST(makeWebhookRequest());
		expect(res.status).toBe(200);
		expect(mockAddCredits).not.toHaveBeenCalled();
	});

	it("grants credits when an async payment later succeeds", async () => {
		const session = makeCheckoutSession();
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.async_payment_succeeded",
			data: { object: session },
		});
		mockDbChain.limit.mockResolvedValueOnce([]);

		const res = await POST(makeWebhookRequest());
		expect(res.status).toBe(200);
		expect(mockAddCredits).toHaveBeenCalledWith(
			expect.objectContaining({ accountId: "account-001", amountCents: 2500 }),
		);
	});

	it("skips duplicate webhook delivery (idempotency)", async () => {
		const session = makeCheckoutSession();
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});
		mockDbChain.limit.mockResolvedValueOnce([{ id: "existing-txn-id" }]);

		const res = await POST(makeWebhookRequest());
		expect(res.status).toBe(200);
		expect(mockAddCredits).not.toHaveBeenCalled();
	});

	it("returns 400 when payment_intent is missing", async () => {
		const session = makeCheckoutSession({ payment_intent: null });
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});

		const res = await POST(makeWebhookRequest());
		expect(res.status).toBe(400);
		expect(mockAddCredits).not.toHaveBeenCalled();
	});

	it("grants credits when a code covers the whole purchase", async () => {
		const session = makeCheckoutSession({
			mode: "payment",
			status: "complete",
			payment_status: "paid",
			payment_intent: null,
			amount_total: 0,
			amount_subtotal: 2500,
		});
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});
		mockDbChain.limit.mockResolvedValueOnce([]);

		const res = await POST(makeWebhookRequest());

		expect(res.status).toBe(200);
		expect(mockAddCredits).toHaveBeenCalledTimes(1);
		expect(mockAddCredits).toHaveBeenCalledWith({
			accountId: "account-001",
			amountCents: 2500,
			referenceId: "cs_test_123",
			referenceType: "stripe_checkout_session",
			metadata: {
				amountCents: 2500,
				stripeSessionId: "cs_test_123",
				paidCents: 0,
			},
		});
	});

	it("grants a fully covered purchase that reports no payment required", async () => {
		const session = makeCheckoutSession({
			mode: "payment",
			status: "complete",
			payment_status: "no_payment_required",
			payment_intent: null,
			amount_total: 0,
			amount_subtotal: 2500,
		});
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});
		mockDbChain.limit.mockResolvedValueOnce([]);

		const res = await POST(makeWebhookRequest());

		expect(res.status).toBe(200);
		expect(mockAddCredits).toHaveBeenCalledWith(
			expect.objectContaining({
				referenceId: "cs_test_123",
				referenceType: "stripe_checkout_session",
			}),
		);
	});

	it("grants a fully covered purchase once across repeat deliveries", async () => {
		const session = makeCheckoutSession({
			mode: "payment",
			status: "complete",
			payment_status: "paid",
			payment_intent: null,
			amount_total: 0,
			amount_subtotal: 2500,
		});
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});
		mockDbChain.limit.mockResolvedValueOnce([{ id: "existing-txn-id" }]);

		const res = await POST(makeWebhookRequest());

		expect(res.status).toBe(200);
		expect(mockAddCredits).not.toHaveBeenCalled();
	});

	it.each([
		["an amount is still due", { amount_total: 2500 }],
		["the checkout is still open", { status: "open" }],
		["the payment is unpaid", { payment_status: "unpaid" }],
		["it is not a payment checkout", { mode: "setup" }],
		["the total is unknown", { amount_total: null }],
		[
			"the price before the code is not the amount being granted",
			{ amount_subtotal: 500 },
		],
		["the price before the code is unknown", { amount_subtotal: null }],
	])("grants nothing without a payment when %s", async (_label, overrides) => {
		const session = makeCheckoutSession({
			mode: "payment",
			status: "complete",
			payment_status: "paid",
			payment_intent: null,
			amount_total: 0,
			amount_subtotal: 2500,
			...overrides,
		});
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});

		const res = await POST(makeWebhookRequest());

		expect(res.status).toBe(400);
		expect(mockAddCredits).not.toHaveBeenCalled();
	});

	it("records what was paid when a code covers part of the purchase", async () => {
		const session = makeCheckoutSession({
			mode: "payment",
			status: "complete",
			amount_total: 500,
		});
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});
		mockDbChain.limit.mockResolvedValueOnce([]);

		const res = await POST(makeWebhookRequest());

		expect(res.status).toBe(200);
		expect(mockAddCredits).toHaveBeenCalledWith({
			accountId: "account-001",
			amountCents: 2500,
			referenceId: "pi_test_abc",
			referenceType: "stripe_payment_intent",
			metadata: {
				amountCents: 2500,
				stripeSessionId: "cs_test_123",
				paidCents: 500,
			},
		});
	});

	it("returns 400 when accountId is missing from metadata", async () => {
		const session = makeCheckoutSession({
			metadata: {
				type: "developer_credits",
				amountCents: "1000",
				userId: "user-123",
			},
		});
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});

		const res = await POST(makeWebhookRequest());
		expect(res.status).toBe(400);
		expect(mockAddCredits).not.toHaveBeenCalled();
	});

	it("returns 400 when amountCents is missing from metadata", async () => {
		const session = makeCheckoutSession({
			metadata: {
				type: "developer_credits",
				accountId: "account-001",
				userId: "user-123",
			},
		});
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});

		const res = await POST(makeWebhookRequest());
		expect(res.status).toBe(400);
		expect(mockAddCredits).not.toHaveBeenCalled();
	});

	it("does not fall through to subscription logic for developer_credits", async () => {
		const session = makeCheckoutSession();
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});
		mockDbChain.limit.mockResolvedValueOnce([]);

		await POST(makeWebhookRequest());
		expect(mockStripe.customers.retrieve).not.toHaveBeenCalled();
		expect(mockStripe.subscriptions.retrieve).not.toHaveBeenCalled();
	});

	it("stores the card from a setup checkout and grants nothing", async () => {
		const session = makeCheckoutSession({
			mode: "setup",
			payment_status: "no_payment_required",
			payment_intent: null,
			setup_intent: "seti_test",
			metadata: { type: "developer_card", accountId: "account-001" },
		});
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.completed",
			data: { object: session },
		});

		const res = await POST(makeWebhookRequest());

		expect(res.status).toBe(200);
		expect(mockSaveCard).toHaveBeenCalledWith(session);
		expect(mockAddCredits).not.toHaveBeenCalled();
		expect(mockStripe.customers.retrieve).not.toHaveBeenCalled();
	});

	it("settles an auto top-up payment that succeeded", async () => {
		const paymentIntent = {
			id: "pi_auto",
			status: "succeeded",
			metadata: { type: "developer_auto_top_up", accountId: "account-001" },
		};
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "payment_intent.succeeded",
			data: { object: paymentIntent },
		});

		const res = await POST(makeWebhookRequest());

		expect(res.status).toBe(200);
		expect(mockSettleAutoTopUp).toHaveBeenCalledWith(
			paymentIntent,
			"succeeded",
		);
		expect(mockAddCredits).not.toHaveBeenCalled();
	});

	it("takes credit back when a charge is refunded", async () => {
		const charge = { id: "ch_1", payment_intent: "pi_test_abc", amount: 2500 };
		mockReverseRefund.mockResolvedValueOnce([{ state: "reversed" }]);
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "charge.refunded",
			data: { object: charge },
		});

		const res = await POST(makeWebhookRequest());

		expect(res.status).toBe(200);
		expect(mockReverseRefund).toHaveBeenCalledTimes(1);
		expect(mockReverseRefund).toHaveBeenCalledWith(charge);
		expect(mockReverseDispute).not.toHaveBeenCalled();
		expect(mockAddCredits).not.toHaveBeenCalled();
		expect(mockStripe.customers.retrieve).not.toHaveBeenCalled();
	});

	it("takes credit back when a payment is disputed", async () => {
		const dispute = { id: "dp_1", payment_intent: "pi_test_abc", amount: 2500 };
		mockReverseDispute.mockResolvedValueOnce({ state: "reversed" });
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "charge.dispute.created",
			data: { object: dispute },
		});

		const res = await POST(makeWebhookRequest());

		expect(res.status).toBe(200);
		expect(mockReverseDispute).toHaveBeenCalledTimes(1);
		expect(mockReverseDispute).toHaveBeenCalledWith(dispute);
		expect(mockReverseRefund).not.toHaveBeenCalled();
		expect(mockStripe.customers.retrieve).not.toHaveBeenCalled();
	});

	it.each([
		["charge.refunded", mockReverseRefund],
		["charge.dispute.created", mockReverseDispute],
	])(
		"asks Stripe to retry %s when the ledger write fails",
		async (type, reverse) => {
			reverse.mockRejectedValueOnce(new Error("database unavailable"));
			mockStripe.webhooks.constructEvent.mockReturnValue({
				type,
				data: { object: { id: "obj_1", payment_intent: "pi_test_abc" } },
			});

			const res = await POST(makeWebhookRequest());

			expect(res.status).toBe(400);
		},
	);

	it.each([
		["charge.refunded", mockReverseRefund, [{ state: "grant_pending" }]],
		["charge.dispute.created", mockReverseDispute, { state: "grant_pending" }],
	])(
		"does not acknowledge %s that arrives before its grant",
		async (type, reverse, pending) => {
			reverse.mockResolvedValueOnce(pending);
			mockStripe.webhooks.constructEvent.mockReturnValue({
				type,
				data: { object: { id: "obj_1", payment_intent: "pi_test_abc" } },
			});

			const res = await POST(makeWebhookRequest());

			expect(res.status).toBe(503);
			expect(mockAddCredits).not.toHaveBeenCalled();
		},
	);

	it.each([
		[
			"charge.refunded",
			mockReverseRefund,
			[{ state: "ignored", reason: "not_a_credit_payment" }],
		],
		[
			"charge.dispute.created",
			mockReverseDispute,
			{ state: "ignored", reason: "not_a_credit_payment" },
		],
		["charge.refunded", mockReverseRefund, [{ state: "duplicate" }]],
	])(
		"acknowledges %s for an unrelated or already handled charge",
		async (type, reverse, outcome) => {
			reverse.mockResolvedValueOnce(outcome);
			mockStripe.webhooks.constructEvent.mockReturnValue({
				type,
				data: { object: { id: "obj_1", payment_intent: "pi_subscription" } },
			});

			mockRevokeProGift.mockClear();
			const res = await POST(makeWebhookRequest());

			expect(res.status).toBe(200);
			const unrelated = [outcome].flat().some((r) => r.state === "ignored");
			expect(mockRevokeProGift).toHaveBeenCalledTimes(unrelated ? 1 : 0);
		},
	);

	it("leaves other dispute and refund events to no handler", async () => {
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "charge.dispute.closed",
			data: { object: { id: "dp_1" } },
		});

		const res = await POST(makeWebhookRequest());

		expect(res.status).toBe(400);
		expect(mockReverseDispute).not.toHaveBeenCalled();
	});

	it("settles an auto top-up payment that failed", async () => {
		const paymentIntent = {
			id: "pi_auto",
			status: "requires_payment_method",
			metadata: { type: "developer_auto_top_up", accountId: "account-001" },
		};
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "payment_intent.payment_failed",
			data: { object: paymentIntent },
		});

		const res = await POST(makeWebhookRequest());

		expect(res.status).toBe(200);
		expect(mockSettleAutoTopUp).toHaveBeenCalledWith(paymentIntent, "failed");
	});
});
