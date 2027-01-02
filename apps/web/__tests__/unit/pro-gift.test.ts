import { createHmac } from "node:crypto";
import { beforeEach, describe, expect, it, vi } from "vitest";

type Metadata = Record<string, string>;

const KEY = "gift-key";
const PAYMENT_ID = "pi_3UpXi0FJxA1XpeSs0ygrXKwv";
const codeFor = (position: number, key = KEY) =>
	`${PAYMENT_ID.slice(3)}-${position}-${createHmac("sha256", key).update(String(position)).digest("hex").slice(0, 20)}`;

const state = vi.hoisted(() => ({
	updates: [] as Record<string, unknown>[],
	livePro: false,
}));

const sendEmail = vi.hoisted(() => vi.fn());
const ensureStripeCustomerId = vi.hoisted(() => vi.fn());
const mockStripe = vi.hoisted(() => ({
	paymentIntents: { retrieve: vi.fn(), update: vi.fn() },
	subscriptions: { retrieve: vi.fn(), create: vi.fn(), cancel: vi.fn() },
	customers: { retrieve: vi.fn(), update: vi.fn() },
	invoiceItems: { list: vi.fn() },
	prices: { retrieve: vi.fn() },
	promotionCodes: { list: vi.fn() },
	checkout: { sessions: { retrieve: vi.fn() } },
}));
const checkoutSessions = vi.hoisted(() => ({ create: vi.fn() }));

vi.mock("@cap/database", () => ({
	db: () => ({
		update: () => ({
			set: (values: Record<string, unknown>) => ({
				where: async () => {
					state.updates.push(values);
				},
			}),
		}),
	}),
}));
vi.mock("@cap/database/emails/config", () => ({ sendEmail }));
vi.mock("@cap/database/emails/pro-gift", () => ({
	ProGift: (props: unknown) => props,
}));
vi.mock("@cap/database/loops/queue", () => ({ enqueueLoopsSync: vi.fn() }));
vi.mock("@cap/database/schema", () => ({ users: { id: "id" } }));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => ({
		STRIPE_SECRET_KEY: "sk_test",
		VERCEL_ENV: "production",
		WEB_URL: "https://cap.test",
	}),
}));
vi.mock("@cap/utils", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/utils")>()),
	stripe: () => mockStripe,
}));
vi.mock("@/lib/checkout/customer", () => ({ ensureStripeCustomerId }));
vi.mock("@/lib/checkout/live-subscription", () => ({
	hasLiveProSubscription: async () => state.livePro,
}));
vi.mock("@/lib/checkout/stripe", () => ({
	checkoutStripe: () => ({ checkout: { sessions: checkoutSessions } }),
}));
vi.mock("@/lib/server-analytics", () => ({ trackServerEvent: vi.fn() }));

import {
	isProGift,
	isProGiftOffer,
	PRO_GIFT_OFFER,
	parseProGiftQuantity,
	withoutGiftSecrets,
} from "@/lib/checkout/pro-gift";
import {
	claimProGift,
	createProGiftSession,
	emailProGiftLinks,
	parseGiftCode,
	revokeProGift,
	viewProGift,
} from "@/lib/checkout/pro-gift-server";

type Recipient = Parameters<typeof claimProGift>[1];

const recipient = (fields: Partial<Recipient> = {}) =>
	({
		id: "user-1",
		email: "friend@example.com",
		stripeSubscriptionStatus: null,
		thirdPartyStripeSubscriptionId: null,
		...fields,
	}) as Recipient;

const payment = ({
	metadata = {},
	charge = {},
	status = "succeeded",
}: {
	metadata?: Metadata;
	charge?: Record<string, unknown>;
	status?: string;
} = {}) => ({
	id: PAYMENT_ID,
	status,
	metadata: {
		type: "pro_gift",
		plan: "yearly",
		quantity: "2",
		giftKey: KEY,
		...metadata,
	},
	latest_charge: { id: "ch_1", refunded: false, disputed: false, ...charge },
});

const giftSubscription = (fields: Record<string, unknown> = {}) => ({
	id: "sub_gift",
	status: "active",
	customer: "cus_1",
	start_date: 1_797_897_600,
	current_period_start: 1_797_897_600,
	current_period_end: 1_829_433_600,
	items: { data: [{ quantity: 1 }] },
	metadata: {
		type: "pro_gift",
		userId: "user-1",
		giftPaymentIntentId: PAYMENT_ID,
		giftPosition: "1",
	},
	...fields,
});

const customer = (fields: Record<string, unknown> = {}) => ({
	id: "cus_1",
	balance: 0,
	currency: null,
	metadata: { userId: "user-1" },
	...fields,
});

const missing = () =>
	Object.assign(new Error("missing"), { code: "resource_missing" });

beforeEach(() => {
	vi.resetAllMocks();
	state.updates = [];
	state.livePro = false;
	mockStripe.paymentIntents.retrieve.mockResolvedValue(payment());
	mockStripe.paymentIntents.update.mockResolvedValue({});
	mockStripe.customers.retrieve.mockResolvedValue(customer());
	mockStripe.invoiceItems.list.mockResolvedValue({ data: [] });
	mockStripe.prices.retrieve.mockResolvedValue({
		id: "price_yearly",
		product: "prod_pro",
		currency: "usd",
		unit_amount: 9800,
		currency_options: {
			usd: { unit_amount: 9800 },
			gbp: { unit_amount: 9800 },
		},
	});
	mockStripe.subscriptions.create.mockResolvedValue(giftSubscription());
	ensureStripeCustomerId.mockResolvedValue("cus_1");
	sendEmail.mockResolvedValue({ data: { id: "email" }, error: null });
});

describe("gift codes", () => {
	it("round-trips a code and refuses anything else without asking Stripe", async () => {
		expect(parseGiftCode(codeFor(2))).toMatchObject({
			paymentIntentId: PAYMENT_ID,
			position: 2,
		});
		for (const code of ["", "abc", codeFor(1).toUpperCase(), "../x-1-0"]) {
			expect(parseGiftCode(code)).toBeNull();
			expect(await viewProGift(code, null)).toEqual({ status: "not_found" });
		}
		expect(mockStripe.paymentIntents.retrieve).not.toHaveBeenCalled();
	});

	it("does not let one gift's link open another", async () => {
		const swapped = codeFor(1).replace("-1-", "-2-");
		for (const code of [swapped, codeFor(3), codeFor(1, "other-key")]) {
			expect(await viewProGift(code, null)).toEqual({ status: "not_found" });
		}
	});

	it("only opens payments that bought a gift and went through", async () => {
		for (const intent of [
			payment({ metadata: { type: "developer_credits" } }),
			payment({ status: "requires_payment_method" }),
		]) {
			mockStripe.paymentIntents.retrieve.mockResolvedValueOnce(intent);
			expect(await viewProGift(codeFor(1), null)).toEqual({
				status: "not_found",
			});
		}
		mockStripe.paymentIntents.retrieve.mockRejectedValueOnce(missing());
		expect(await viewProGift(codeFor(1), null)).toEqual({
			status: "not_found",
		});
	});

	it("caps how many gifts one payment can hold", () => {
		expect(parseProGiftQuantity(20)).toBe(20);
		for (const quantity of [0, 21, 1.5, "3", null]) {
			expect(parseProGiftQuantity(quantity)).toBeNull();
		}
	});
});

describe("claiming a gift", () => {
	it("starts a plan at full price with the gift taken off, and never renews it", async () => {
		const result = await claimProGift(codeFor(1), recipient(), "gbp");

		expect(result).toEqual({
			status: "yours",
			plan: "yearly",
			endsAt: 1_829_433_600,
		});
		expect(mockStripe.subscriptions.create).toHaveBeenCalledWith(
			expect.objectContaining({
				customer: "cus_1",
				currency: "gbp",
				items: [{ price: "price_yearly", quantity: 1 }],
				add_invoice_items: [
					{
						price_data: {
							currency: "gbp",
							product: "prod_pro",
							unit_amount: -9800,
						},
					},
				],
				cancel_at_period_end: true,
				payment_behavior: "error_if_incomplete",
			}),
			{ idempotencyKey: `pro-gift-${PAYMENT_ID}-1-0` },
		);
		expect(state.updates).toEqual([
			{
				stripeSubscriptionId: "sub_gift",
				stripeSubscriptionStatus: "active",
				stripeCustomerId: "cus_1",
				inviteQuota: 1,
			},
		]);
		expect(mockStripe.paymentIntents.update).toHaveBeenCalledWith(PAYMENT_ID, {
			metadata: { gift_1: "sub_gift" },
		});
	});

	it("keeps the currency the customer already pays in", async () => {
		mockStripe.customers.retrieve.mockResolvedValue(
			customer({ currency: "gbp" }),
		);
		await claimProGift(codeFor(1), recipient(), "usd");
		expect(mockStripe.subscriptions.create.mock.calls[0]?.[0].currency).toBe(
			"gbp",
		);
	});

	it("leaves the gift unused for someone who already has Pro", async () => {
		const seat = recipient({
			thirdPartyStripeSubscriptionId: "sub_team",
		} as Partial<Recipient>);
		expect(await claimProGift(codeFor(1), seat, "usd")).toMatchObject({
			status: "already_pro",
		});
		state.livePro = true;
		expect(await claimProGift(codeFor(1), recipient(), "usd")).toMatchObject({
			status: "already_pro",
		});
		expect(mockStripe.subscriptions.create).not.toHaveBeenCalled();
	});

	it("tells the loser of a race that the gift is gone", async () => {
		mockStripe.subscriptions.create.mockRejectedValue(
			Object.assign(new Error("key reused"), {
				type: "StripeIdempotencyError",
			}),
		);
		mockStripe.paymentIntents.retrieve
			.mockResolvedValueOnce(payment())
			.mockResolvedValue(payment({ metadata: { gift_1: "sub_other" } }));
		mockStripe.subscriptions.retrieve.mockResolvedValue(
			giftSubscription({ id: "sub_other", metadata: { userId: "user-2" } }),
		);

		expect(await claimProGift(codeFor(1), recipient(), "usd")).toEqual({
			status: "claimed",
			plan: "yearly",
		});
		expect(state.updates).toEqual([]);
	});

	it("shows a claimed gift only to the person who claimed it", async () => {
		mockStripe.paymentIntents.retrieve.mockResolvedValue(
			payment({ metadata: { gift_1: "sub_gift" } }),
		);
		mockStripe.subscriptions.retrieve.mockResolvedValue(giftSubscription());

		expect(await viewProGift(codeFor(1), recipient())).toMatchObject({
			status: "yours",
		});
		expect(
			await viewProGift(
				codeFor(1),
				recipient({ id: "user-2" } as Partial<Recipient>),
			),
		).toMatchObject({ status: "claimed" });
		expect(await viewProGift(codeFor(1), null)).toMatchObject({
			status: "claimed",
		});
		expect(await viewProGift(codeFor(2), null)).toMatchObject({
			status: "claimable",
		});
	});

	it("still gives Pro when recording the claim fails", async () => {
		vi.spyOn(console, "error").mockImplementation(() => {});
		mockStripe.paymentIntents.update.mockRejectedValue(new Error("timeout"));
		expect(await claimProGift(codeFor(1), recipient(), "usd")).toMatchObject({
			status: "yours",
		});
		expect(state.updates).toHaveLength(1);
	});

	it("refuses rather than charging someone who owes money", async () => {
		mockStripe.customers.retrieve.mockResolvedValueOnce(
			customer({ balance: 500 }),
		);
		await expect(
			claimProGift(codeFor(1), recipient(), "usd"),
		).rejects.toThrow();
		mockStripe.invoiceItems.list.mockResolvedValueOnce({
			data: [{ id: "ii_1" }],
		});
		await expect(
			claimProGift(codeFor(1), recipient(), "usd"),
		).rejects.toThrow();
		expect(mockStripe.subscriptions.create).not.toHaveBeenCalled();
	});

	it("links an old customer to the account so the plan can end later", async () => {
		await claimProGift(codeFor(1), recipient(), "usd");
		expect(mockStripe.customers.update).not.toHaveBeenCalled();
		mockStripe.customers.retrieve.mockResolvedValue(
			customer({ metadata: { source: "app" } }),
		);
		await claimProGift(codeFor(2), recipient(), "usd");
		expect(mockStripe.customers.update).toHaveBeenCalledWith("cus_1", {
			metadata: { userId: "user-1" },
		});
	});

	it("lets the gift be claimed again after Stripe refuses a claim", async () => {
		mockStripe.subscriptions.create.mockRejectedValueOnce(
			Object.assign(new Error("declined"), { type: "StripeCardError" }),
		);
		await expect(
			claimProGift(codeFor(1), recipient(), "usd"),
		).rejects.toThrow();
		expect(mockStripe.paymentIntents.update).toHaveBeenCalledWith(PAYMENT_ID, {
			metadata: { gift_1_attempt: "1" },
		});

		mockStripe.paymentIntents.retrieve.mockResolvedValue(
			payment({ metadata: { gift_1_attempt: "1" } }),
		);
		await claimProGift(codeFor(1), recipient(), "usd");
		expect(mockStripe.subscriptions.create.mock.lastCall?.[1]).toEqual({
			idempotencyKey: `pro-gift-${PAYMENT_ID}-1-1`,
		});
	});

	it("keeps the same key after a server error, which may have gone through", async () => {
		mockStripe.subscriptions.create.mockRejectedValueOnce(
			Object.assign(new Error("boom"), { type: "StripeAPIError" }),
		);
		await expect(
			claimProGift(codeFor(1), recipient(), "usd"),
		).rejects.toThrow();
		expect(mockStripe.paymentIntents.update).not.toHaveBeenCalled();
	});

	it("does not offer a claim to someone whose plan is paused", async () => {
		const paused = recipient({ stripeSubscriptionStatus: "paused" });
		expect(await claimProGift(codeFor(1), paused, "usd")).toEqual({
			status: "paused",
			plan: "yearly",
		});
		expect(mockStripe.subscriptions.create).not.toHaveBeenCalled();
	});
});

describe("selling a gift", () => {
	it("charges the listed price once, in the buyer's currency", async () => {
		checkoutSessions.create.mockResolvedValue({ url: "https://pay.test" });
		await createProGiftSession({
			plan: "yearly",
			quantity: 3,
			currency: "gbp",
			buyer: null,
		});
		const params = checkoutSessions.create.mock.calls[0]?.[0];
		expect(params).toMatchObject({
			mode: "payment",
			adaptive_pricing: { enabled: false },
			line_items: [
				{ quantity: 3, price_data: { currency: "gbp", unit_amount: 9800 } },
			],
			metadata: { type: "pro_gift", plan: "yearly", quantity: "3" },
		});
		expect(params.payment_intent_data.metadata.giftKey).toMatch(
			/^[0-9a-f]{48}$/,
		);
		expect(params.metadata.giftKey).toBeUndefined();
		expect(params.customer).toBeUndefined();
		expect(params.discounts).toBeUndefined();
		expect(params.allow_promotion_codes).toBeUndefined();
	});

	describe("with a code", () => {
		const order = {
			plan: "yearly",
			quantity: 1,
			currency: "usd",
			buyer: null,
		} as const;

		beforeEach(() => {
			vi.useFakeTimers({ now: PRO_GIFT_OFFER.endsAt - 1000 });
			checkoutSessions.create.mockResolvedValue({ url: "https://pay.test" });
			mockStripe.promotionCodes.list.mockResolvedValue({
				data: [{ id: "promo_gift" }],
			});
			return () => vi.useRealTimers();
		});

		it("takes the gift offer off the listed price", async () => {
			await createProGiftSession({ ...order, promo: "christmas20" });
			expect(mockStripe.promotionCodes.list).toHaveBeenCalledWith(
				expect.objectContaining({ code: PRO_GIFT_OFFER.code, active: true }),
			);
			expect(checkoutSessions.create.mock.calls[0]?.[0]).toMatchObject({
				discounts: [{ promotion_code: "promo_gift" }],
				line_items: [{ price_data: { unit_amount: 9800 } }],
			});
		});

		it("ignores every other code, and the offer once it ends", async () => {
			await createProGiftSession({ ...order, promo: "SOMETHING_ELSE" });
			vi.setSystemTime(PRO_GIFT_OFFER.endsAt);
			await createProGiftSession({ ...order, promo: PRO_GIFT_OFFER.code });
			expect(isProGiftOffer(PRO_GIFT_OFFER.code)).toBe(false);
			expect(mockStripe.promotionCodes.list).not.toHaveBeenCalled();
			for (const [params] of checkoutSessions.create.mock.calls) {
				expect(params).not.toHaveProperty("discounts");
				expect(params).not.toHaveProperty("allow_promotion_codes");
			}
		});

		it("still sells the gift when Stripe turns the code down", async () => {
			checkoutSessions.create.mockRejectedValueOnce(
				Object.assign(new Error("not applicable"), {
					type: "StripeInvalidRequestError",
					param: "discounts[0][promotion_code]",
				}),
			);
			await createProGiftSession({ ...order, promo: PRO_GIFT_OFFER.code });
			expect(checkoutSessions.create).toHaveBeenCalledTimes(2);
			const retry = checkoutSessions.create.mock.calls[1]?.[0];
			expect(retry).not.toHaveProperty("discounts");
			expect(retry).not.toHaveProperty("allow_promotion_codes");
		});
	});

	const session = {
		id: "cs_test_a1B2c3D4e5F6",
		status: "complete",
		payment_status: "paid",
		payment_intent: PAYMENT_ID,
		metadata: { type: "pro_gift" },
		customer_details: { email: "buyer@example.com" },
	};
	type Session = Parameters<typeof emailProGiftLinks>[0];

	it("emails every link, once per order", async () => {
		mockStripe.checkout.sessions.retrieve.mockResolvedValue(session);
		await emailProGiftLinks(session as unknown as Session);
		expect(sendEmail).toHaveBeenCalledWith(
			expect.objectContaining({
				email: "buyer@example.com",
				idempotencyKey: `pro-gift-${session.id}`,
				react: expect.objectContaining({
					links: [1, 2].map(
						(position) => `https://cap.test/gift/${codeFor(position)}`,
					),
				}),
			}),
		);
	});

	it("waits for the money before emailing links", async () => {
		const unpaid = { ...session, payment_status: "unpaid" };
		mockStripe.checkout.sessions.retrieve.mockResolvedValue(unpaid);
		await emailProGiftLinks(unpaid as unknown as Session);
		expect(sendEmail).not.toHaveBeenCalled();
	});

	it("asks Stripe to retry when the email could go through later", async () => {
		mockStripe.checkout.sessions.retrieve.mockResolvedValue(session);
		sendEmail.mockResolvedValue({
			data: null,
			error: { name: "rate_limit_exceeded", message: "slow down" },
		});
		await expect(
			emailProGiftLinks(session as unknown as Session),
		).rejects.toThrow();
		sendEmail.mockResolvedValue({
			data: null,
			error: { name: "validation_error", message: "bad address" },
		});
		await expect(
			emailProGiftLinks(session as unknown as Session),
		).resolves.toBeUndefined();
	});
});

describe("returned payments", () => {
	it("ends plans claimed from a refunded or disputed gift", async () => {
		for (const charge of [{ refunded: true }, { disputed: true }]) {
			mockStripe.subscriptions.cancel.mockClear();
			mockStripe.paymentIntents.retrieve.mockResolvedValue(
				payment({ charge, metadata: { gift_2: "sub_gift" } }),
			);
			mockStripe.subscriptions.retrieve.mockResolvedValue(giftSubscription());
			await revokeProGift({ payment_intent: PAYMENT_ID });
			expect(mockStripe.subscriptions.cancel.mock.calls).toEqual([
				["sub_gift"],
			]);
			expect(await viewProGift(codeFor(1), null)).toEqual({
				status: "refunded",
			});
		}
	});

	it("keeps a plan its owner has paid into since", async () => {
		vi.spyOn(console, "error").mockImplementation(() => {});
		mockStripe.paymentIntents.retrieve.mockResolvedValue(
			payment({ charge: { disputed: true }, metadata: { gift_1: "sub_gift" } }),
		);
		for (const paid of [
			{ current_period_start: 1_800_576_000 },
			{ items: { data: [{ quantity: 2 }] } },
		]) {
			mockStripe.subscriptions.retrieve.mockResolvedValue(
				giftSubscription(paid),
			);
			await revokeProGift({ payment_intent: PAYMENT_ID });
		}
		expect(mockStripe.subscriptions.cancel).not.toHaveBeenCalled();
	});

	it("leaves partly refunded gifts and other payments alone", async () => {
		mockStripe.paymentIntents.retrieve.mockResolvedValue(
			payment({ metadata: { gift_1: "sub_gift" } }),
		);
		await revokeProGift({ payment_intent: PAYMENT_ID });
		mockStripe.paymentIntents.retrieve.mockResolvedValue(
			payment({ metadata: { type: "" } }),
		);
		await revokeProGift({ payment_intent: PAYMENT_ID });
		await revokeProGift({ payment_intent: null });
		expect(mockStripe.subscriptions.cancel).not.toHaveBeenCalled();
	});

	it("recognises gifts by their marker only", () => {
		expect(isProGift({ metadata: { type: "pro_gift" } })).toBe(true);
		expect(isProGift({ metadata: {} })).toBe(false);
		expect(isProGift({})).toBe(false);
	});
});

describe("analytics", () => {
	it("never carries a working gift link or order", () => {
		const code = codeFor(1);
		const session = "cs_live_a1B2c3D4e5F6g7H8";
		const event = JSON.stringify({
			type: "track",
			payload: {
				name: "screen_view",
				properties: {
					__path: `https://cap.so/gift/${code}`,
					__referrer: `https://cap.so/login?next=%2Fgift%2F${code}`,
					other: `https://cap.so/gift/sent?session_id=${session}`,
				},
			},
		});
		const sent = withoutGiftSecrets(event);
		expect(sent).not.toContain(code);
		expect(sent).not.toContain(session);
		expect(JSON.parse(sent).payload.properties).toEqual({
			__path: "https://cap.so/gift/hidden",
			__referrer: "https://cap.so/login?next=%2Fgift%2Fhidden",
			other: "https://cap.so/gift/sent?session_id=hidden",
		});
	});

	it("leaves every other event as it was", () => {
		const event = JSON.stringify({
			__path: "https://cap.so/checkout/complete?session_id=cs_live_a1B2c3D4e5",
			name: "gift/abc",
		});
		expect(withoutGiftSecrets(event)).toBe(event);
	});
});
