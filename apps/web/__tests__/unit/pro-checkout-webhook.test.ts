import { beforeEach, describe, expect, it, vi } from "vitest";

type Row = {
	id: string;
	email: string;
	stripeSubscriptionId: string | null;
	stripeSubscriptionStatus?: string | null;
	stripeCustomerId?: string | null;
	inviteQuota?: number;
	onboarding_completed_at?: Date | null;
};

const state = {
	users: [] as Row[],
	updates: [] as Record<string, unknown>[],
	inserts: [] as Record<string, unknown>[],
	lookupError: null as Error | null,
};

const matches = (row: Row, condition: unknown) => {
	const eq = (condition as { eq?: [string, string] } | undefined)?.eq;
	if (!eq) return false;
	const [field, value] = eq;
	return row[field as keyof Row] === value;
};

const query = () => {
	let condition: unknown;
	let changes: Record<string, unknown> | undefined;
	const run = () => {
		if (!changes && state.lookupError) throw state.lookupError;
		const rows = state.users.filter((row) => matches(row, condition));
		if (!changes) return rows;
		for (const row of rows) Object.assign(row, changes);
		return undefined;
	};
	const builder = {
		select: () => builder,
		from: () => builder,
		innerJoin: () => builder,
		where: (next: unknown) => {
			condition = next;
			const rows = Promise.resolve().then(run);
			return Object.assign(rows, { limit: () => rows });
		},
		update: () => builder,
		set: (values: Record<string, unknown>) => {
			changes = Object.fromEntries(
				Object.entries(values).filter(([, value]) => value !== undefined),
			);
			state.updates.push(values);
			return builder;
		},
		insert: () => builder,
		values: async (values: Row) => {
			state.inserts.push(values);
			state.users.push({ ...values, stripeSubscriptionId: null });
		},
	};
	return builder;
};

vi.mock("@cap/database", () => ({ db: () => query() }));
vi.mock("@cap/database/helpers", () => ({ nanoId: () => "guest-user" }));
vi.mock("@cap/database/loops/queue", () => ({ enqueueLoopsSync: vi.fn() }));
vi.mock("@cap/database/emails/config", () => ({ sendEmail: vi.fn() }));
vi.mock("@cap/database/emails/payment-failed", () => ({
	PaymentFailed: vi.fn(),
}));
vi.mock("@cap/database/schema", () => ({
	developerCreditTransactions: {},
	signedBaas: {},
	users: { id: "id", email: "email" },
}));
vi.mock("@cap/env", () => ({
	buildEnv: {},
	serverEnv: () => ({ STRIPE_WEBHOOK_SECRET: "whsec_test" }),
}));
vi.mock("@cap/web-domain", () => ({
	Organisation: { OrganisationId: { make: (v: string) => v } },
	User: { UserId: { make: (v: string) => v } },
}));
vi.mock("drizzle-orm", () => ({
	and: vi.fn(),
	eq: (a: unknown, b: unknown) => ({ eq: [a, b] }),
	inArray: vi.fn(),
	isNull: vi.fn(),
	ne: vi.fn(),
	or: vi.fn(),
	sql: vi.fn(),
}));
vi.mock("@/lib/baa/billing", () => ({
	attachPaidBaaCheckout: vi.fn(),
	ensureBaaHasPro: vi.fn(),
	hasBaaProWaiver: vi.fn(),
	hasPaidBaaInvoice: vi.fn(),
	isSignedBaaPrice: () => false,
	isSignedBaaSubscription: () => false,
}));
vi.mock("@/lib/sso/billing", () => ({
	attachSsoCheckout: vi.fn(),
	getSsoBillingForSubscription: vi.fn(async () => null),
	syncSsoSubscription: vi.fn(),
}));
vi.mock("@/lib/developer-credits", () => ({ addCreditsToAccount: vi.fn() }));
vi.mock("@/lib/server-analytics", () => ({ trackServerEvent: vi.fn() }));
const recovery = vi.hoisted(() => ({ recoverExpiredCheckout: vi.fn() }));
vi.mock("@/lib/checkout/recovery", () => recovery);
const proGift = vi.hoisted(() => ({
	emailProGiftLinks: vi.fn(),
	recordProGiftClaim: vi.fn(),
	revokeProGift: vi.fn(),
}));
vi.mock("@/lib/checkout/pro-gift-server", () => proGift);

const mockStripe = {
	webhooks: { constructEvent: vi.fn() },
	customers: { retrieve: vi.fn(), update: vi.fn() },
	subscriptions: { retrieve: vi.fn(), list: vi.fn() },
	invoices: { list: vi.fn(), voidInvoice: vi.fn(), retrieve: vi.fn() },
};

vi.mock("@cap/utils", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@cap/utils")>();
	return {
		stripe: () => mockStripe,
		isProSubscription: () => true,
		isSsoSubscription: () => false,
		isStandaloneScimSubscription: () => false,
		proEntitlementStatus: actual.proEntitlementStatus,
		capPauseStartsAt: actual.capPauseStartsAt,
	};
});

const completed = (
	metadata: Record<string, string>,
	{ customer = "cus_1", subscription = "sub_1" } = {},
) => ({
	type: "checkout.session.completed",
	data: {
		object: {
			id: "cs_test_1",
			customer,
			subscription,
			payment_status: "paid",
			metadata,
			customer_details: { email: "paid@example.com" },
		},
	},
});

type FakeSubscription = {
	id: string;
	status: string;
	customer: string;
	metadata: Record<string, string>;
	items: { data: { quantity: number; price: { id: string } }[] };
};

const fakeSubscription = (
	id: string,
	customer: string,
	quantity: number,
	status = "active",
): FakeSubscription => ({
	id,
	status,
	customer,
	metadata: {},
	items: { data: [{ quantity, price: { id: "price_pro" } }] },
});

const subscriptionEvent = (type: string, subscription: FakeSubscription) => ({
	type,
	data: { object: subscription },
});

const stripeSubscriptions = (subscriptions: FakeSubscription[]) => {
	mockStripe.subscriptions.retrieve.mockImplementation(async (id: string) => {
		const subscription = subscriptions.find((sub) => sub.id === id);
		if (!subscription) {
			throw Object.assign(new Error(`No such subscription: '${id}'`), {
				code: "resource_missing",
			});
		}
		return subscription;
	});
	mockStripe.subscriptions.list.mockImplementation(
		async ({ customer }: { customer: string }) => ({
			data: subscriptions.filter((sub) => sub.customer === customer),
		}),
	);
};

const request = () =>
	new Request("https://cap.test/api/webhooks/stripe", {
		method: "POST",
		headers: { "Stripe-Signature": "sig_test" },
		body: "{}",
	});

describe("Stripe webhook: Cap Pro checkout fulfilment", () => {
	let POST: typeof import("@/app/api/webhooks/stripe/route").POST;

	beforeEach(async () => {
		vi.clearAllMocks();
		state.users = [];
		state.updates = [];
		state.inserts = [];
		state.lookupError = null;
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			status: "active",
			metadata: {},
			items: { data: [{ quantity: 3, price: { id: "price_pro" } }] },
		});
		mockStripe.customers.update.mockResolvedValue({});
		POST = (await import("@/app/api/webhooks/stripe/route")).POST;
	});

	it("finds a signed-in buyer through the session when the customer no longer points at them", async () => {
		state.users = [
			{ id: "user-1", email: "new@example.com", stripeSubscriptionId: null },
		];
		mockStripe.customers.retrieve.mockResolvedValue({
			id: "cus_1",
			email: "old@example.com",
			metadata: {},
		});
		mockStripe.webhooks.constructEvent.mockReturnValue(
			completed({ dubCustomerId: "user-1", checkoutUi: "elements" }),
		);

		const response = await POST(request());

		expect(response.status).toBe(200);
		expect(state.updates).toContainEqual(
			expect.objectContaining({
				stripeSubscriptionId: "sub_1",
				stripeSubscriptionStatus: "active",
				stripeCustomerId: "cus_1",
				inviteQuota: 3,
			}),
		);
		expect(mockStripe.customers.update).toHaveBeenCalledWith("cus_1", {
			metadata: { userId: "user-1" },
		});
	});

	it("falls back to the session buyer when the customer's userId is stale", async () => {
		vi.useFakeTimers();
		state.users = [
			{ id: "user-1", email: "new@example.com", stripeSubscriptionId: null },
		];
		mockStripe.customers.retrieve.mockResolvedValue({
			id: "cus_1",
			email: "old@example.com",
			metadata: { userId: "deleted-user", source: "app" },
		});
		mockStripe.webhooks.constructEvent.mockReturnValue(
			completed({ dubCustomerId: "user-1" }),
		);

		const pending = POST(request());
		await vi.runAllTimersAsync();
		const response = await pending;
		vi.useRealTimers();

		expect(response.status).toBe(200);
		expect(state.updates).toContainEqual(
			expect.objectContaining({
				stripeSubscriptionId: "sub_1",
				inviteQuota: 3,
			}),
		);
		expect(mockStripe.customers.update).toHaveBeenCalledWith("cus_1", {
			metadata: { userId: "user-1", source: "app" },
		});
	});

	it.each<Record<string, string>>([
		{ dubCustomerId: "user-1" },
		{ guestCheckout: "true" },
	])(
		"asks Stripe to retry when the buyer cannot be looked up (%j)",
		async (metadata) => {
			vi.useFakeTimers();
			state.users = [
				{ id: "user-1", email: "paid@example.com", stripeSubscriptionId: null },
			];
			state.lookupError = new Error("connection lost");
			mockStripe.customers.retrieve.mockResolvedValue({
				id: "cus_1",
				email: "paid@example.com",
				metadata: {},
			});
			mockStripe.webhooks.constructEvent.mockReturnValue(completed(metadata));

			const pending = POST(request());
			await vi.runAllTimersAsync();
			const failed = await pending;
			vi.useRealTimers();

			expect(failed.status).toBe(400);
			expect(state.updates).toEqual([]);
			expect(state.inserts).toEqual([]);
			expect(mockStripe.customers.update).not.toHaveBeenCalled();

			state.lookupError = null;
			expect((await POST(request())).status).toBe(200);
			expect(state.inserts).toEqual([]);
			expect(state.updates).toContainEqual(
				expect.objectContaining({
					stripeSubscriptionId: "sub_1",
					stripeCustomerId: "cus_1",
				}),
			);
		},
	);

	it("gives no paid seats when a retried checkout's plan has ended", async () => {
		state.users = [
			{
				id: "user-1",
				email: "paid@example.com",
				stripeSubscriptionId: "sub_1",
				stripeSubscriptionStatus: "canceled",
			},
		];
		mockStripe.customers.retrieve.mockResolvedValue({
			id: "cus_1",
			email: "paid@example.com",
			metadata: { userId: "user-1" },
		});
		stripeSubscriptions([fakeSubscription("sub_1", "cus_1", 5, "canceled")]);
		mockStripe.webhooks.constructEvent.mockReturnValue(
			completed({ dubCustomerId: "user-1" }),
		);

		expect((await POST(request())).status).toBe(200);
		expect(state.updates).toContainEqual(
			expect.objectContaining({
				stripeSubscriptionStatus: "canceled",
				inviteQuota: 1,
			}),
		);
	});

	it("emails gift links without putting the buyer on Pro", async () => {
		state.users = [
			{ id: "user-1", email: "paid@example.com", stripeSubscriptionId: null },
		];
		for (const type of [
			"checkout.session.completed",
			"checkout.session.async_payment_succeeded",
		]) {
			const event = completed({ type: "pro_gift" }, { subscription: "" });
			mockStripe.webhooks.constructEvent.mockReturnValue({ ...event, type });
			expect((await POST(request())).status).toBe(200);
		}
		expect(proGift.emailProGiftLinks).toHaveBeenCalledTimes(2);
		expect(state.updates).toEqual([]);
		expect(state.inserts).toEqual([]);
	});

	it.each<Record<string, string>>([
		{ productType: "commercialLicense" },
		{ guestCheckout: "true" },
	])(
		"accepts a one-off purchase without touching the account (%j)",
		async (metadata) => {
			state.users = [
				{ id: "user-1", email: "paid@example.com", stripeSubscriptionId: null },
			];
			mockStripe.customers.retrieve.mockResolvedValue({
				id: "cus_1",
				email: "paid@example.com",
				metadata: {},
			});
			stripeSubscriptions([]);
			mockStripe.webhooks.constructEvent.mockReturnValue(
				completed(metadata, { subscription: "" }),
			);

			expect((await POST(request())).status).toBe(200);
			expect(state.updates).toEqual([]);
			expect(state.inserts).toEqual([]);
			expect(mockStripe.customers.update).not.toHaveBeenCalled();
		},
	);

	it("puts whoever claimed a gift on Pro from the creation event", async () => {
		state.users = [
			{ id: "user-1", email: "paid@example.com", stripeSubscriptionId: null },
		];
		mockStripe.customers.retrieve.mockResolvedValue({
			id: "cus_1",
			email: "paid@example.com",
			metadata: { userId: "user-1" },
		});
		const gift = {
			...fakeSubscription("sub_gift", "cus_1", 1),
			metadata: { type: "pro_gift" },
		};
		const bought = fakeSubscription("sub_bought", "cus_1", 1);
		stripeSubscriptions([gift]);

		mockStripe.webhooks.constructEvent.mockReturnValue(
			subscriptionEvent("customer.subscription.created", bought),
		);
		expect((await POST(request())).status).toBe(200);
		expect(proGift.recordProGiftClaim).not.toHaveBeenCalled();
		expect(state.updates).toEqual([]);

		mockStripe.webhooks.constructEvent.mockReturnValue(
			subscriptionEvent("customer.subscription.created", gift),
		);
		expect((await POST(request())).status).toBe(200);
		expect(proGift.recordProGiftClaim).toHaveBeenCalledWith(gift);
		expect(state.updates).toEqual([
			{
				stripeSubscriptionId: "sub_gift",
				stripeSubscriptionStatus: "active",
				stripeCustomerId: "cus_1",
				inviteQuota: 1,
			},
		]);
	});

	it("leaves the customer alone when its userId already matches", async () => {
		state.users = [
			{ id: "user-1", email: "paid@example.com", stripeSubscriptionId: null },
		];
		mockStripe.customers.retrieve.mockResolvedValue({
			id: "cus_1",
			email: "paid@example.com",
			metadata: { userId: "user-1" },
		});
		mockStripe.webhooks.constructEvent.mockReturnValue(
			completed({ dubCustomerId: "user-1" }),
		);

		const response = await POST(request());

		expect(response.status).toBe(200);
		expect(mockStripe.customers.update).not.toHaveBeenCalled();
		expect(state.updates).toContainEqual(
			expect.objectContaining({ stripeSubscriptionId: "sub_1" }),
		);
	});

	it("creates and links a new account for a guest", async () => {
		vi.useFakeTimers();
		mockStripe.customers.retrieve.mockResolvedValue({
			id: "cus_1",
			email: "guest@example.com",
			metadata: {},
		});
		mockStripe.webhooks.constructEvent.mockReturnValue(
			completed({ guestCheckout: "true", checkoutUi: "elements" }),
		);

		const pending = POST(request());
		await vi.runAllTimersAsync();
		const response = await pending;
		vi.useRealTimers();

		expect(response.status).toBe(200);
		expect(state.inserts).toEqual([
			expect.objectContaining({ id: "guest-user", email: "guest@example.com" }),
		]);
		expect(mockStripe.customers.update).toHaveBeenCalledTimes(1);
		expect(mockStripe.customers.update).toHaveBeenCalledWith("cus_1", {
			metadata: { userId: "guest-user" },
		});
		expect(state.updates).toContainEqual(
			expect.objectContaining({
				stripeSubscriptionId: "sub_1",
				inviteQuota: 3,
			}),
		);
	});

	it("gives Pro to the existing account when a guest pays with its email", async () => {
		state.users = [
			{ id: "user-2", email: "guest@example.com", stripeSubscriptionId: null },
		];
		mockStripe.customers.retrieve.mockResolvedValue({
			id: "cus_1",
			email: "guest@example.com",
			metadata: {},
		});
		mockStripe.webhooks.constructEvent.mockReturnValue(
			completed({ guestCheckout: "true" }),
		);

		const response = await POST(request());

		expect(response.status).toBe(200);
		expect(state.inserts).toEqual([]);
		expect(mockStripe.customers.update).toHaveBeenCalledWith("cus_1", {
			metadata: { userId: "user-2" },
		});
	});

	it.each([
		["checkout.session.completed", completed({})],
		[
			"customer.subscription.updated",
			subscriptionEvent(
				"customer.subscription.updated",
				fakeSubscription("sub_1", "cus_1", 3),
			),
		],
	])(
		"acknowledges %s when no account matches the customer",
		async (_, event) => {
			vi.useFakeTimers();
			stripeSubscriptions([fakeSubscription("sub_1", "cus_1", 3)]);
			mockStripe.customers.retrieve.mockResolvedValue({
				id: "cus_1",
				email: "gone@example.com",
				metadata: { userId: "user-gone" },
			});
			mockStripe.webhooks.constructEvent.mockReturnValue(event);

			const pending = POST(request());
			await vi.runAllTimersAsync();
			const response = await pending;
			vi.useRealTimers();

			expect(response.status).toBe(202);
			expect(state.updates).toEqual([]);
			expect(state.inserts).toEqual([]);
			expect(mockStripe.customers.update).not.toHaveBeenCalled();
		},
	);

	describe("an account that already has a live subscription", () => {
		const owner = () => ({
			id: "user-own",
			email: "owner@example.com",
			stripeSubscriptionId: "sub_own",
			stripeSubscriptionStatus: "active",
			stripeCustomerId: "cus_own",
			inviteQuota: 5,
		});
		const guestCustomer = {
			id: "cus_guest",
			email: "owner@example.com",
			metadata: {},
		};

		beforeEach(() => {
			state.users = [owner()];
			mockStripe.customers.retrieve.mockResolvedValue(guestCustomer);
		});

		it("keeps its subscription, customer and seats when a guest pays with its email", async () => {
			const guestSubscription = fakeSubscription("sub_guest", "cus_guest", 1);
			stripeSubscriptions([
				fakeSubscription("sub_own", "cus_own", 5),
				guestSubscription,
			]);

			mockStripe.webhooks.constructEvent.mockReturnValue(
				completed(
					{ guestCheckout: "true", checkoutUi: "elements" },
					{ customer: "cus_guest", subscription: "sub_guest" },
				),
			);
			expect((await POST(request())).status).toBe(200);

			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.updated", guestSubscription),
			);
			expect((await POST(request())).status).toBe(200);

			stripeSubscriptions([fakeSubscription("sub_own", "cus_own", 5)]);
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent(
					"customer.subscription.deleted",
					fakeSubscription("sub_guest", "cus_guest", 1, "canceled"),
				),
			);
			expect((await POST(request())).status).toBe(200);

			expect(state.users).toEqual([owner()]);
			expect(state.updates).toEqual([]);
			expect(state.inserts).toEqual([]);
			expect(mockStripe.customers.update).not.toHaveBeenCalled();
		});

		it.each([
			[
				"customer.subscription.updated",
				fakeSubscription("sub_guest", "cus_guest", 1, "past_due"),
			],
			[
				"customer.subscription.deleted",
				fakeSubscription("sub_guest", "cus_guest", 1, "canceled"),
			],
		])(
			"ignores %s for a different subscription linked to the account",
			async (type, subscription) => {
				stripeSubscriptions([
					fakeSubscription("sub_own", "cus_own", 5),
					subscription,
				]);
				mockStripe.customers.retrieve.mockResolvedValue({
					...guestCustomer,
					metadata: { userId: "user-own" },
				});
				mockStripe.webhooks.constructEvent.mockReturnValue(
					subscriptionEvent(type, subscription),
				);

				expect((await POST(request())).status).toBe(200);
				expect(state.users).toEqual([owner()]);
				expect(state.updates).toEqual([]);
			},
		);

		it("keeps the tracked subscription when the signed-in owner completes a second checkout", async () => {
			stripeSubscriptions([
				fakeSubscription("sub_own", "cus_own", 5),
				fakeSubscription("sub_second", "cus_own", 2),
			]);
			mockStripe.customers.retrieve.mockResolvedValue({
				id: "cus_own",
				email: "owner@example.com",
				metadata: { userId: "user-own" },
			});
			mockStripe.webhooks.constructEvent.mockReturnValue(
				completed(
					{ dubCustomerId: "user-own", checkoutUi: "elements" },
					{ customer: "cus_own", subscription: "sub_second" },
				),
			);

			expect((await POST(request())).status).toBe(200);
			expect(state.users).toEqual([owner()]);
			expect(state.updates).toEqual([]);
		});

		it("asks Stripe to retry when the current subscription cannot be checked", async () => {
			stripeSubscriptions([fakeSubscription("sub_guest", "cus_guest", 1)]);
			const retrieve =
				mockStripe.subscriptions.retrieve.getMockImplementation();
			mockStripe.subscriptions.retrieve.mockImplementation(
				async (id: string) => {
					if (id === "sub_own") throw new Error("Stripe unavailable");
					return retrieve?.(id);
				},
			);
			mockStripe.webhooks.constructEvent.mockReturnValue(
				completed(
					{ guestCheckout: "true" },
					{ customer: "cus_guest", subscription: "sub_guest" },
				),
			);

			expect((await POST(request())).status).toBe(400);
			expect(state.users).toEqual([owner()]);
			expect(mockStripe.customers.update).not.toHaveBeenCalled();
		});

		it("still applies changes to its own current subscription", async () => {
			const updated = fakeSubscription("sub_own", "cus_own", 7);
			stripeSubscriptions([updated]);
			mockStripe.customers.retrieve.mockResolvedValue({
				id: "cus_own",
				email: "owner@example.com",
				metadata: { userId: "user-own" },
			});
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.updated", updated),
			);

			expect((await POST(request())).status).toBe(200);
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionId: "sub_own",
				stripeCustomerId: "cus_own",
				inviteQuota: 7,
			});

			const canceled = fakeSubscription("sub_own", "cus_own", 7, "canceled");
			stripeSubscriptions([canceled]);
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.deleted", canceled),
			);

			expect((await POST(request())).status).toBe(200);
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionId: "sub_own",
				stripeSubscriptionStatus: "canceled",
				inviteQuota: 1,
			});
		});

		it("saves an update when the account can be looked up again", async () => {
			vi.useFakeTimers();
			const updated = fakeSubscription("sub_own", "cus_own", 7);
			stripeSubscriptions([updated]);
			mockStripe.customers.retrieve.mockResolvedValue({
				id: "cus_own",
				email: "owner@example.com",
				metadata: { userId: "user-own" },
			});
			state.lookupError = new Error("connection lost");
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.updated", updated),
			);

			const pending = POST(request());
			await vi.runAllTimersAsync();
			const failed = await pending;
			vi.useRealTimers();

			expect(failed.status).toBe(400);
			expect(state.updates).toEqual([]);

			state.lookupError = null;
			expect((await POST(request())).status).toBe(200);
			expect(state.users[0]).toMatchObject({ inviteQuota: 7 });
		});

		it("acknowledges an update for a customer without an account", async () => {
			vi.useFakeTimers();
			state.users = [];
			const updated = fakeSubscription("sub_own", "cus_own", 7);
			stripeSubscriptions([updated]);
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.updated", updated),
			);

			const pending = POST(request());
			await vi.runAllTimersAsync();
			const response = await pending;
			vi.useRealTimers();

			expect(response.status).toBe(202);
			expect(state.updates).toEqual([]);
		});

		describe("an update that arrives out of order", () => {
			const ownCustomer = {
				id: "cus_own",
				email: "owner@example.com",
				metadata: { userId: "user-own" },
			};

			beforeEach(() => {
				mockStripe.customers.retrieve.mockResolvedValue(ownCustomer);
			});

			it("keeps the account canceled when a stale past_due update lands after the deleted event", async () => {
				const canceled = fakeSubscription("sub_own", "cus_own", 5, "canceled");
				stripeSubscriptions([canceled]);
				mockStripe.webhooks.constructEvent.mockReturnValue(
					subscriptionEvent("customer.subscription.deleted", canceled),
				);
				expect((await POST(request())).status).toBe(200);
				expect(state.users[0]).toMatchObject({
					stripeSubscriptionStatus: "canceled",
					inviteQuota: 1,
				});

				state.updates = [];
				mockStripe.webhooks.constructEvent.mockReturnValue(
					subscriptionEvent(
						"customer.subscription.updated",
						fakeSubscription("sub_own", "cus_own", 5, "past_due"),
					),
				);
				expect((await POST(request())).status).toBe(200);
				expect(state.updates).toEqual([]);
				expect(state.users[0]).toMatchObject({
					stripeSubscriptionId: "sub_own",
					stripeSubscriptionStatus: "canceled",
					inviteQuota: 1,
				});
			});

			it("asks Stripe when the customer's list does not include the subscription", async () => {
				state.users = [{ ...owner(), stripeSubscriptionStatus: "canceled" }];
				stripeSubscriptions([
					fakeSubscription("sub_own", "cus_elsewhere", 5, "canceled"),
				]);
				mockStripe.webhooks.constructEvent.mockReturnValue(
					subscriptionEvent(
						"customer.subscription.updated",
						fakeSubscription("sub_own", "cus_own", 5, "active"),
					),
				);

				expect((await POST(request())).status).toBe(200);
				expect(mockStripe.subscriptions.retrieve).toHaveBeenCalledWith(
					"sub_own",
				);
				expect(state.users[0]).toMatchObject({
					stripeSubscriptionStatus: "canceled",
				});
			});

			it("still writes an in-order past_due update", async () => {
				const pastDue = fakeSubscription("sub_own", "cus_own", 5, "past_due");
				stripeSubscriptions([pastDue]);
				mockStripe.webhooks.constructEvent.mockReturnValue(
					subscriptionEvent("customer.subscription.updated", pastDue),
				);

				expect((await POST(request())).status).toBe(200);
				expect(mockStripe.subscriptions.retrieve).not.toHaveBeenCalled();
				expect(state.users[0]).toMatchObject({
					stripeSubscriptionId: "sub_own",
					stripeSubscriptionStatus: "past_due",
					inviteQuota: 5,
				});
			});

			it.each([
				["past_due", "active"],
				["active", "past_due"],
				["active", "unpaid"],
			])(
				"writes the current status when a %s update arrives after %s",
				async (eventStatus, currentStatus) => {
					stripeSubscriptions([
						fakeSubscription("sub_own", "cus_own", 5, currentStatus),
					]);
					mockStripe.webhooks.constructEvent.mockReturnValue(
						subscriptionEvent(
							"customer.subscription.updated",
							fakeSubscription("sub_own", "cus_own", 5, eventStatus),
						),
					);

					expect((await POST(request())).status).toBe(200);
					expect(mockStripe.subscriptions.retrieve).not.toHaveBeenCalled();
					expect(state.users[0]).toMatchObject({
						stripeSubscriptionId: "sub_own",
						stripeSubscriptionStatus: currentStatus,
					});
				},
			);

			it("writes a canceled update without asking Stripe again", async () => {
				stripeSubscriptions([]);
				mockStripe.webhooks.constructEvent.mockReturnValue(
					subscriptionEvent(
						"customer.subscription.updated",
						fakeSubscription("sub_own", "cus_own", 5, "canceled"),
					),
				);

				expect((await POST(request())).status).toBe(200);
				expect(mockStripe.subscriptions.retrieve).not.toHaveBeenCalled();
				expect(state.users[0]).toMatchObject({
					stripeSubscriptionStatus: "canceled",
				});
			});
		});

		it("ignores a pause event that arrives after the owner resumed", async () => {
			state.users = [{ ...owner(), stripeSubscriptionStatus: "paused" }];
			const startsAt = 1_775_088_000;
			const stalePaused = {
				...fakeSubscription("sub_own", "cus_own", 1),
				current_period_start: startsAt,
				pause_collection: { behavior: "void", resumes_at: startsAt + 5e6 },
				metadata: { cap_pause_starts_at: String(startsAt) },
			};
			const resumed = {
				...fakeSubscription("sub_own", "cus_own", 1),
				current_period_start: startsAt + 1000,
				pause_collection: null,
				metadata: { cap_pause_starts_at: "" },
			};
			stripeSubscriptions([resumed]);
			mockStripe.customers.retrieve.mockResolvedValue({
				id: "cus_own",
				email: "owner@example.com",
				metadata: { userId: "user-own" },
			});
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.updated", stalePaused),
			);

			expect((await POST(request())).status).toBe(200);
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionId: "sub_own",
				stripeSubscriptionStatus: "active",
			});
		});

		it("keeps Pro for a paid plan paused outside Cap", async () => {
			const draftPaused = {
				...fakeSubscription("sub_own", "cus_own", 1),
				current_period_start: 1_775_088_000,
				pause_collection: { behavior: "keep_as_draft", resumes_at: null },
			};
			stripeSubscriptions([draftPaused]);
			mockStripe.customers.retrieve.mockResolvedValue({
				id: "cus_own",
				email: "owner@example.com",
				metadata: { userId: "user-own" },
			});
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.updated", draftPaused),
			);

			expect((await POST(request())).status).toBe(200);
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionId: "sub_own",
				stripeSubscriptionStatus: "active",
			});
		});

		it("ends Pro by email when the customer's userId names a deleted account", async () => {
			state.users = [{ ...owner(), stripeSubscriptionStatus: "past_due" }];
			const canceled = fakeSubscription("sub_own", "cus_own", 5, "canceled");
			stripeSubscriptions([canceled]);
			mockStripe.customers.retrieve.mockResolvedValue({
				id: "cus_own",
				email: "owner@example.com",
				metadata: { userId: "user-gone" },
			});
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.deleted", canceled),
			);

			expect((await POST(request())).status).toBe(200);
			expect(state.users[0]).toMatchObject({
				id: "user-own",
				stripeSubscriptionId: "sub_own",
				stripeSubscriptionStatus: "canceled",
				inviteQuota: 1,
			});
			expect(mockStripe.customers.update).toHaveBeenCalledWith("cus_own", {
				metadata: { userId: "user-own" },
			});
		});

		it("moves the account onto the customer's other live subscription when the tracked one is deleted", async () => {
			const canceled = fakeSubscription("sub_own", "cus_own", 5, "canceled");
			stripeSubscriptions([
				canceled,
				fakeSubscription("sub_second", "cus_own", 2, "past_due"),
			]);
			mockStripe.customers.retrieve.mockResolvedValue({
				id: "cus_own",
				email: "owner@example.com",
				metadata: { userId: "user-own" },
			});
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.deleted", canceled),
			);

			expect((await POST(request())).status).toBe(200);
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionId: "sub_second",
				stripeSubscriptionStatus: "past_due",
				stripeCustomerId: "cus_own",
				inviteQuota: 2,
			});
		});

		it.each([
			[
				"has been canceled",
				[fakeSubscription("sub_own", "cus_own", 5, "canceled")],
			],
			["no longer exists", []],
		])(
			"gives Pro to the account from a guest purchase once its subscription %s",
			async (_, ownSubscriptions) => {
				stripeSubscriptions([
					...ownSubscriptions,
					fakeSubscription("sub_guest", "cus_guest", 2),
				]);
				mockStripe.webhooks.constructEvent.mockReturnValue(
					completed(
						{ guestCheckout: "true" },
						{ customer: "cus_guest", subscription: "sub_guest" },
					),
				);

				expect((await POST(request())).status).toBe(200);
				expect(state.inserts).toEqual([]);
				expect(state.users[0]).toMatchObject({
					stripeSubscriptionId: "sub_guest",
					stripeSubscriptionStatus: "active",
					stripeCustomerId: "cus_guest",
					inviteQuota: 2,
				});
				expect(mockStripe.customers.update).toHaveBeenCalledWith("cus_guest", {
					metadata: { userId: "user-own" },
				});
			},
		);
	});

	describe("a subscription the cancel flow ended", () => {
		const ended = (reason = "cancellation_requested") => ({
			...fakeSubscription("sub_own", "cus_own", 1, "canceled"),
			cancellation_details: { reason },
		});
		const marked = {
			id: "in_renewal",
			metadata: { cap_void_on_cancel: "true" },
		};

		beforeEach(() => {
			state.users = [
				{
					id: "user-own",
					email: "owner@example.com",
					stripeSubscriptionId: "sub_own",
					stripeSubscriptionStatus: "past_due",
					stripeCustomerId: "cus_own",
					inviteQuota: 1,
				},
			];
			mockStripe.customers.retrieve.mockResolvedValue({
				id: "cus_own",
				email: "owner@example.com",
				metadata: { userId: "user-own" },
			});
			mockStripe.invoices.list.mockResolvedValue({ data: [marked] });
			mockStripe.invoices.retrieve.mockResolvedValue({
				id: "in_renewal",
				status: "open",
			});
		});

		it("voids its marked open renewal and ends Pro", async () => {
			const canceled = ended();
			stripeSubscriptions([canceled]);
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.deleted", canceled),
			);

			expect((await POST(request())).status).toBe(200);
			expect(mockStripe.invoices.list).toHaveBeenCalledWith({
				subscription: "sub_own",
				status: "open",
				limit: 100,
			});
			expect(mockStripe.invoices.voidInvoice).toHaveBeenCalledWith(
				"in_renewal",
			);
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionStatus: "canceled",
			});
		});

		it("asks Stripe to redeliver when the void fails", async () => {
			const canceled = ended();
			stripeSubscriptions([canceled]);
			mockStripe.invoices.voidInvoice.mockRejectedValueOnce(new Error("down"));
			const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.deleted", canceled),
			);

			expect((await POST(request())).status).not.toBe(200);
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionStatus: "past_due",
			});

			expect((await POST(request())).status).toBe(200);
			expect(mockStripe.invoices.voidInvoice).toHaveBeenCalledTimes(2);
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionStatus: "canceled",
			});
			errorSpy.mockRestore();
		});

		it("accepts a renewal the cancel flow already voided", async () => {
			const canceled = ended();
			stripeSubscriptions([canceled]);
			mockStripe.invoices.voidInvoice.mockRejectedValueOnce(
				new Error("not open"),
			);
			mockStripe.invoices.retrieve.mockResolvedValueOnce({
				id: "in_renewal",
				status: "void",
			});
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.deleted", canceled),
			);

			expect((await POST(request())).status).toBe(200);
		});

		it("leaves an open invoice without the marker alone", async () => {
			const canceled = ended();
			stripeSubscriptions([canceled]);
			mockStripe.invoices.list.mockResolvedValue({
				data: [{ id: "in_other", metadata: {} }],
			});
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.deleted", canceled),
			);

			expect((await POST(request())).status).toBe(200);
			expect(mockStripe.invoices.voidInvoice).not.toHaveBeenCalled();
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionStatus: "canceled",
			});
		});

		it("leaves invoices alone when failed payments ended the plan", async () => {
			const canceled = ended("payment_failed");
			stripeSubscriptions([canceled]);
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.deleted", canceled),
			);

			expect((await POST(request())).status).toBe(200);
			expect(mockStripe.invoices.list).not.toHaveBeenCalled();
			expect(mockStripe.invoices.voidInvoice).not.toHaveBeenCalled();
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionStatus: "canceled",
			});
		});

		it("stays canceled when the marker's invoice.updated lands after the deleted event", async () => {
			const canceled = ended();
			stripeSubscriptions([canceled]);
			mockStripe.webhooks.constructEvent.mockReturnValue(
				subscriptionEvent("customer.subscription.deleted", canceled),
			);
			expect((await POST(request())).status).toBe(200);
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionStatus: "canceled",
			});
			const writes = state.updates.length;

			mockStripe.webhooks.constructEvent.mockReturnValue({
				type: "invoice.updated",
				data: {
					object: {
						id: "in_renewal",
						status: "open",
						customer: "cus_own",
						subscription: "sub_own",
						metadata: { cap_void_on_cancel: "true" },
					},
				},
			});
			// The route does not handle invoice.updated, so it writes nothing.
			await POST(request());

			expect(state.updates).toHaveLength(writes);
			expect(state.users[0]).toMatchObject({
				stripeSubscriptionId: "sub_own",
				stripeSubscriptionStatus: "canceled",
			});
		});
	});

	it("records onboarding completion for a signed-in onboarding checkout", async () => {
		state.users = [
			{ id: "user-1", email: "paid@example.com", stripeSubscriptionId: null },
		];
		mockStripe.customers.retrieve.mockResolvedValue({
			id: "cus_1",
			email: "paid@example.com",
			metadata: { userId: "user-1" },
		});
		mockStripe.webhooks.constructEvent.mockReturnValue(
			completed({ dubCustomerId: "user-1", isOnBoarding: "true" }),
		);

		expect((await POST(request())).status).toBe(200);
		expect(state.users[0]).toMatchObject({
			stripeSubscriptionId: "sub_1",
			stripeCustomerId: "cus_1",
			inviteQuota: 3,
		});
		expect(state.users[0]?.onboarding_completed_at).toBeInstanceOf(Date);
	});

	it("acknowledges expired checkouts after deciding on a recovery email", async () => {
		recovery.recoverExpiredCheckout.mockResolvedValueOnce({
			sent: false,
			reason: "disabled",
		});
		const expired = {
			id: "cs_test_expired",
			mode: "subscription",
			status: "expired",
			metadata: { dubCustomerId: "user-1" },
		};
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.expired",
			data: { object: expired },
		});

		const response = await POST(request());

		expect(response.status).toBe(200);
		expect(recovery.recoverExpiredCheckout).toHaveBeenCalledWith(expired);
		expect(state.updates).toEqual([]);
	});

	it("lets Stripe retry an expired checkout when the recovery email fails", async () => {
		recovery.recoverExpiredCheckout.mockRejectedValueOnce(
			new Error("provider down"),
		);
		mockStripe.webhooks.constructEvent.mockReturnValue({
			type: "checkout.session.expired",
			data: { object: { id: "cs_test_expired" } },
		});

		const response = await POST(request());

		expect(response.status).toBe(400);
	});
});
