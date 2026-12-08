import type { HttpApi } from "@effect/platform";
import type { Layer as EffectLayer } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	user: null as Record<string, unknown> | null,
	stripe: {
		subscriptions: { retrieve: vi.fn() },
		billingPortal: { sessions: { create: vi.fn() } },
	},
}));

vi.mock("@cap/database", () => ({
	db: () => ({
		update: () => ({ set: () => ({ where: async () => [] }) }),
	}),
}));
vi.mock("@cap/database/emails/config", () => ({ sendEmail: vi.fn() }));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => mocks.user,
}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: true },
	serverEnv: () => ({
		WEB_URL: "https://cap.test",
		CAP_PAYMENT_RECOVERY: true,
	}),
}));
vi.mock("@cap/utils", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/utils")>()),
	stripe: () => mocks.stripe,
}));
vi.mock("@/lib/server-analytics", () => ({ trackServerEvent: vi.fn() }));
vi.mock("@/lib/rate-limit", () => ({
	isRateLimited: async () => false,
	RATE_LIMIT_IDS: { CARD_UPDATE: "card-update" },
}));

type ApiLayer = EffectLayer.Layer<HttpApi.Api>;

vi.mock("@/lib/server", async () => {
	const { HttpApiBuilder, HttpServer } = await import("@effect/platform");
	const { Layer } = await import("effect");
	return {
		apiToHandler: (api: ApiLayer) => {
			const { handler } = HttpApiBuilder.toWebHandler(
				Layer.mergeAll(api, HttpServer.layerContext),
			);
			return (request: Request) => handler(request);
		},
	};
});

import { GET } from "@/app/api/billing/update-card/route";

const PORTAL_URL = "https://billing.stripe.test/session/abc";

const start = async (from = "final") => {
	const response = await GET(
		new Request(`https://cap.test/api/billing/update-card?from=${from}`),
	);
	return {
		status: response.status,
		location: response.headers.get("location"),
	};
};

const canceledSubscription = (overrides: Record<string, unknown> = {}) => ({
	id: "sub_1",
	customer: "cus_1",
	status: "canceled",
	items: {
		data: [{ quantity: 1, price: { recurring: { interval: "month" } } }],
	},
	...overrides,
});

beforeEach(() => {
	mocks.user = {
		id: "user-1",
		email: "owner@example.com",
		stripeCustomerId: "cus_1",
		stripeSubscriptionId: "sub_1",
		stripeSubscriptionStatus: "canceled",
		thirdPartyStripeSubscriptionId: null,
	};
	mocks.stripe.subscriptions.retrieve
		.mockReset()
		.mockResolvedValue(canceledSubscription());
	mocks.stripe.billingPortal.sessions.create
		.mockReset()
		.mockResolvedValue({ url: PORTAL_URL });
});

describe("card update link after the plan lapsed", () => {
	it("restarts a lapsed monthly plan at checkout instead of a card form", async () => {
		const result = await start();

		expect(result.status).toBe(303);
		expect(result.location).toBe(
			"https://cap.test/checkout?plan=monthly&seats=1&source=card_update",
		);
		expect(mocks.stripe.subscriptions.retrieve).toHaveBeenCalledWith("sub_1");
		expect(mocks.stripe.billingPortal.sessions.create).not.toHaveBeenCalled();
	});

	it("keeps the yearly interval and seat count of the lapsed plan", async () => {
		mocks.stripe.subscriptions.retrieve.mockResolvedValue(
			canceledSubscription({
				items: {
					data: [{ quantity: 3, price: { recurring: { interval: "year" } } }],
				},
			}),
		);

		const result = await start("stripe");

		expect(result.location).toBe(
			"https://cap.test/checkout?plan=yearly&seats=3&source=card_update",
		);
	});

	it("still opens the card form while the plan is past due", async () => {
		mocks.user = { ...mocks.user, stripeSubscriptionStatus: "past_due" };

		const result = await start();

		expect(result.location).toBe(PORTAL_URL);
		expect(mocks.stripe.subscriptions.retrieve).not.toHaveBeenCalled();
		expect(mocks.stripe.billingPortal.sessions.create).toHaveBeenCalledWith(
			expect.objectContaining({
				customer: "cus_1",
				flow_data: expect.objectContaining({ type: "payment_method_update" }),
			}),
		);
	});

	it("opens the card form when Stripe does not show the plan as canceled", async () => {
		mocks.stripe.subscriptions.retrieve.mockResolvedValue(
			canceledSubscription({ status: "past_due" }),
		);

		expect((await start()).location).toBe(PORTAL_URL);
	});

	it("ignores a subscription that belongs to another customer", async () => {
		mocks.stripe.subscriptions.retrieve.mockResolvedValue(
			canceledSubscription({ customer: "cus_other" }),
		);

		expect((await start()).location).toBe(PORTAL_URL);
	});

	it("falls back to the card form when the lookup fails", async () => {
		mocks.stripe.subscriptions.retrieve.mockRejectedValue(
			new Error("stripe down"),
		);

		expect((await start()).location).toBe(PORTAL_URL);
		expect(mocks.stripe.billingPortal.sessions.create).toHaveBeenCalledTimes(1);
	});

	it("skips the lookup for third-party plans and users without a plan", async () => {
		for (const overrides of [
			{ thirdPartyStripeSubscriptionId: "sub_partner" },
			{ stripeSubscriptionId: null, stripeSubscriptionStatus: null },
		]) {
			mocks.user = { ...mocks.user, ...overrides };

			expect((await start()).location).toBe(PORTAL_URL);
		}
		expect(mocks.stripe.subscriptions.retrieve).not.toHaveBeenCalled();
	});
});
