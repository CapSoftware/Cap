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

vi.mock("@cap/env", () => ({
	buildEnv: {},
	serverEnv: () => ({
		STRIPE_WEBHOOK_SECRET: "whsec_test",
		WEB_URL: "https://cap.test",
	}),
}));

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

describe("Stripe webhook - failed plan change payments", () => {
	let POST: typeof import("@/app/api/webhooks/stripe/route").POST;

	beforeEach(async () => {
		vi.clearAllMocks();
		resetDbChain();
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

	it("skips the payment-failed email when the plan change is still pending", async () => {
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
		expect(mockStripe.subscriptions.retrieve).toHaveBeenCalledWith("sub_1");
		expect(sendEmail).not.toHaveBeenCalled();
	});

	it("still emails when a plan change was applied and its payment failed", async () => {
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "invoice.payment_failed",
			data: { object: failedInvoice("subscription_update") },
		});
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			status: "past_due",
			metadata: {},
			items: { data: [{ price: { id: "price_pro" } }] },
			pending_update: null,
		});

		const response = await POST(makeWebhookRequest());

		expect(response.status).toBe(200);
		expect(sendEmail).toHaveBeenCalledTimes(1);
	});

	it("still emails on a failed renewal without checking for a pending change", async () => {
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "invoice.payment_failed",
			data: { object: failedInvoice("subscription_cycle") },
		});

		const response = await POST(makeWebhookRequest());

		expect(response.status).toBe(200);
		expect(mockStripe.subscriptions.retrieve).not.toHaveBeenCalled();
		expect(sendEmail).toHaveBeenCalledTimes(1);
	});
});
