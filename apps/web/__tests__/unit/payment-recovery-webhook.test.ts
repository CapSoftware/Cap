import { sendEmail } from "@cap/database/emails/config";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mockDbChain = {
	select: vi.fn(),
	from: vi.fn(),
	innerJoin: vi.fn(),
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
		fn.mockReset();
	}
	mockDbChain.select.mockReturnValue(mockDbChain);
	mockDbChain.from.mockReturnValue(mockDbChain);
	mockDbChain.innerJoin.mockReturnValue(mockDbChain);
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

vi.mock("@cap/database/emails/config", () => ({
	sendEmail: vi.fn(),
}));

vi.mock("@cap/database/schema", () => ({
	developerCreditTransactions: {
		id: "id",
		accountId: "accountId",
		referenceId: "referenceId",
		referenceType: "referenceType",
	},
	signedBaas: {
		id: "signedBaaId",
		organizationId: "signedBaaOrganizationId",
		stripeSubscriptionId: "signedBaaStripeSubscriptionId",
		status: "signedBaaStatus",
		userId: "signedBaaUserId",
		signedAt: "signedBaaSignedAt",
		updatedAt: "signedBaaUpdatedAt",
	},
	users: {
		id: "id",
		email: "email",
		stripeCustomerId: "stripeCustomerId",
		stripeSubscriptionId: "stripeSubscriptionId",
	},
	organizations: { id: "organizationId", ownerId: "ownerId" },
}));

const env = vi.hoisted(() => ({
	STRIPE_WEBHOOK_SECRET: "whsec_test",
	WEB_URL: "https://cap.test",
	CAP_PAYMENT_RECOVERY: true,
}));

vi.mock("@cap/env", () => ({
	buildEnv: {},
	serverEnv: () => env,
}));

const recovery = vi.hoisted(() => ({
	recordFailedPayment: vi.fn(),
	markInvoiceRecovered: vi.fn(),
}));

vi.mock("@/lib/billing/payment-recovery", () => recovery);

vi.mock("@/lib/developer-credits", () => ({
	addCreditsToAccount: vi.fn(),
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
		cancel: vi.fn(),
	},
};

vi.mock("@cap/utils", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@cap/utils")>();
	return { ...actual, stripe: () => mockStripe };
});

vi.mock("@/lib/sso/billing", () => ({
	attachSsoCheckout: vi.fn(),
	getSsoBillingForSubscription: vi.fn(),
	syncSsoSubscription: vi.fn(),
}));

vi.mock("drizzle-orm", () => ({
	and: vi.fn((...args: unknown[]) => args),
	eq: vi.fn((a: unknown, b: unknown) => ({ eq: [a, b] })),
	inArray: vi.fn((a: unknown, b: unknown[]) => ({ inArray: [a, b] })),
	isNull: vi.fn((a: unknown) => ({ isNull: a })),
	ne: vi.fn((a: unknown, b: unknown) => ({ ne: [a, b] })),
	sql: (parts: TemplateStringsArray, ...values: unknown[]) => ({
		parts: [...parts],
		values,
	}),
	or: vi.fn((...args: unknown[]) => args),
}));

vi.mock("@/lib/server-analytics", () => ({
	trackServerEvent: vi.fn().mockResolvedValue(undefined),
}));

function makeWebhookRequest() {
	return new Request("https://cap.test/api/webhooks/stripe", {
		method: "POST",
		headers: {
			"Content-Type": "application/json",
			"Stripe-Signature": "sig_test",
		},
		body: "{}",
	});
}

function failedInvoice(billingReason: string) {
	return {
		id: "in_1",
		customer: "cus_1",
		subscription: "sub_1",
		billing_reason: billingReason,
		attempt_count: 1,
		next_payment_attempt: 1_900_000_000,
		metadata: {},
		subscription_details: { metadata: {} },
		lines: { data: [{ price: { id: "price_pro" } }] },
	};
}

describe("Stripe webhook - payment recovery", () => {
	let POST: typeof import("@/app/api/webhooks/stripe/route").POST;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetDbChain();
		env.CAP_PAYMENT_RECOVERY = true;
		recovery.recordFailedPayment.mockResolvedValue({
			sent: true,
			step: "first",
		});
		recovery.markInvoiceRecovered.mockResolvedValue(undefined);
		mockStripe.customers.retrieve.mockResolvedValue({
			id: "cus_1",
			email: "owner@example.com",
			metadata: { userId: "user-1" },
		});
		mockDbChain.limit.mockResolvedValue([
			{ id: "user-1", email: "owner@example.com" },
		]);
		const mod = await import("@/app/api/webhooks/stripe/route");
		POST = mod.POST;
	});

	it("hands every renewal failure to the recovery sequence instead of the old email", async () => {
		const invoice = {
			...failedInvoice("subscription_cycle"),
			attempt_count: 4,
		};
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "invoice.payment_failed",
			data: { object: invoice },
		});

		const response = await POST(makeWebhookRequest());

		expect(response.status).toBe(200);
		expect(recovery.recordFailedPayment).toHaveBeenCalledWith(
			invoice,
			"user-1",
			expect.any(Date),
		);
		expect(sendEmail).not.toHaveBeenCalled();
	});

	it("still skips plan changes that are pending", async () => {
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "invoice.payment_failed",
			data: { object: failedInvoice("subscription_update") },
		});
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			status: "active",
			metadata: {},
			items: { data: [{ price: { id: "price_pro" } }] },
			pending_update: { expires_at: 1_900_000_000 },
		});

		const response = await POST(makeWebhookRequest());

		expect(response.status).toBe(200);
		expect(recovery.recordFailedPayment).not.toHaveBeenCalled();
		expect(sendEmail).not.toHaveBeenCalled();
	});

	it("skips checkout failures", async () => {
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "invoice.payment_failed",
			data: { object: failedInvoice("subscription_create") },
		});

		await POST(makeWebhookRequest());

		expect(recovery.recordFailedPayment).not.toHaveBeenCalled();
	});

	it.each([true, false])(
		"handles a failed renewal once the account can be looked up (recovery %s)",
		async (recoveryEnabled) => {
			vi.useFakeTimers();
			env.CAP_PAYMENT_RECOVERY = recoveryEnabled;
			mockStripe.webhooks.constructEvent.mockReturnValue({
				type: "invoice.payment_failed",
				data: { object: failedInvoice("subscription_cycle") },
			});
			mockDbChain.limit.mockRejectedValue(new Error("connection lost"));

			const pending = POST(makeWebhookRequest());
			await vi.runAllTimersAsync();
			const failed = await pending;
			vi.useRealTimers();

			expect(failed.status).toBe(400);
			expect(recovery.recordFailedPayment).not.toHaveBeenCalled();
			expect(sendEmail).not.toHaveBeenCalled();

			mockDbChain.limit.mockResolvedValue([
				{ id: "user-1", email: "owner@example.com" },
			]);
			expect((await POST(makeWebhookRequest())).status).toBe(200);
			expect(recovery.recordFailedPayment).toHaveBeenCalledTimes(
				recoveryEnabled ? 1 : 0,
			);
			expect(sendEmail).toHaveBeenCalledTimes(recoveryEnabled ? 0 : 1);
		},
	);

	it("acknowledges a failed renewal for a customer without an account", async () => {
		vi.useFakeTimers();
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "invoice.payment_failed",
			data: { object: failedInvoice("subscription_cycle") },
		});
		mockDbChain.limit.mockResolvedValue([]);

		const pending = POST(makeWebhookRequest());
		await vi.runAllTimersAsync();
		const response = await pending;
		vi.useRealTimers();

		expect(response.status).toBe(200);
		expect(recovery.recordFailedPayment).not.toHaveBeenCalled();
	});

	it("stops the sequence when the invoice is paid", async () => {
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "invoice.paid",
			data: { object: { ...failedInvoice("subscription_cycle"), paid: true } },
		});

		const response = await POST(makeWebhookRequest());

		expect(response.status).toBe(200);
		expect(recovery.markInvoiceRecovered).toHaveBeenCalledWith(
			"in_1",
			expect.any(Date),
		);
	});

	it("keeps the old behaviour when the flag is off", async () => {
		env.CAP_PAYMENT_RECOVERY = false;
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "invoice.payment_failed",
			data: { object: failedInvoice("subscription_cycle") },
		});

		const response = await POST(makeWebhookRequest());

		expect(response.status).toBe(200);
		expect(recovery.recordFailedPayment).not.toHaveBeenCalled();
		expect(sendEmail).toHaveBeenCalledTimes(1);
	});

	it("does not touch recovery rows for paid invoices when the flag is off", async () => {
		env.CAP_PAYMENT_RECOVERY = false;
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "invoice.paid",
			data: { object: { ...failedInvoice("subscription_cycle"), paid: true } },
		});

		await POST(makeWebhookRequest());

		expect(recovery.markInvoiceRecovered).not.toHaveBeenCalled();
	});
});
