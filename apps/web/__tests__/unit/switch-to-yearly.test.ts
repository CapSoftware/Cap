import { getCurrentUser } from "@cap/database/auth/session";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mockDb = {
	select: vi.fn(),
	from: vi.fn(),
	where: vi.fn(),
	limit: vi.fn(),
};

const mockStripe = {
	subscriptions: { retrieve: vi.fn(), update: vi.fn() },
	invoices: { retrieveUpcoming: vi.fn() },
};

vi.mock("@cap/database", () => ({ db: () => mockDb }));
vi.mock("@cap/database/auth/session", () => ({ getCurrentUser: vi.fn() }));
vi.mock("@cap/database/schema", () => ({
	users: {
		id: "userId",
		stripeCustomerId: "stripeCustomerId",
		stripeSubscriptionId: "stripeSubscriptionId",
	},
}));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: true },
	serverEnv: () => ({ VERCEL_ENV: "production" }),
}));
vi.mock("@cap/utils", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@cap/utils")>();
	return { ...actual, stripe: () => mockStripe };
});
vi.mock("drizzle-orm", () => ({
	eq: vi.fn((field: unknown, value: unknown) => ({ field, value })),
}));
const revalidatePathMock = vi.fn();
vi.mock("next/cache", () => ({ revalidatePath: revalidatePathMock }));
const isRateLimitedMock = vi.fn();
vi.mock("@/lib/rate-limit", () => ({
	isRateLimited: isRateLimitedMock,
	RATE_LIMIT_IDS: { CHECKOUT: "rl_checkout" },
}));

const mockGetCurrentUser = getCurrentUser as ReturnType<typeof vi.fn>;

const YEARLY = "price_1S2al7FJxA1XpeSsJCI5Z2UD";
const MONTHLY = "price_1S2akxFJxA1XpeSsfoAUUbpJ";
const PRODUCT = "prod_pro";
const NOW = Math.floor(Date.now() / 1000);

const UPCOMING = {
	amount_due: 28200,
	currency: "usd",
	period_end: 1794429164,
	lines: {
		data: [
			{ proration: true, amount: -1200, period: { end: 1794429164 } },
			{ proration: false, amount: 29400, period: { end: 1825965166 } },
		],
	},
};

const quote = (overrides: Record<string, unknown> = {}) => ({
	quantity: 3,
	dueToday: 28200,
	prorationDate: NOW,
	...overrides,
});

function subscription(overrides: Record<string, unknown> = {}) {
	return {
		id: "sub_1",
		customer: "cus_1",
		status: "active",
		cancel_at_period_end: false,
		current_period_start: NOW - 86400,
		metadata: {},
		items: {
			data: [
				{
					id: "si_1",
					quantity: 3,
					price: {
						id: MONTHLY,
						product: PRODUCT,
						recurring: { interval: "month" },
					},
				},
			],
		},
		...overrides,
	};
}

function setup(sub = subscription()) {
	mockGetCurrentUser.mockResolvedValue({ id: "user_1" });
	mockDb.select.mockReturnValue(mockDb);
	mockDb.from.mockReturnValue(mockDb);
	mockDb.where.mockReturnValue(mockDb);
	mockDb.limit.mockResolvedValue([
		{ stripeSubscriptionId: "sub_1", stripeCustomerId: "cus_1" },
	]);
	mockStripe.subscriptions.retrieve.mockResolvedValue(sub);
	mockStripe.invoices.retrieveUpcoming.mockResolvedValue(UPCOMING);
	isRateLimitedMock.mockResolvedValue(false);
}

describe("switch to yearly", () => {
	beforeEach(() => {
		vi.clearAllMocks();
	});

	it("previews a year at the yearly price less the unused month", async () => {
		setup();
		const { previewYearlySwitch } = await import(
			"@/actions/billing/switch-to-yearly"
		);

		const preview = await previewYearlySwitch();

		expect(preview).toEqual({
			ok: true,
			quantity: 3,
			dueToday: 28200,
			yearlyAmount: 29400,
			renewsOn: 1825965166,
			currency: "usd",
			prorationDate: expect.any(Number),
		});
		expect(mockStripe.invoices.retrieveUpcoming).toHaveBeenCalledWith({
			customer: "cus_1",
			subscription: "sub_1",
			subscription_items: [{ id: "si_1", price: YEARLY, quantity: 3 }],
			subscription_proration_behavior: "always_invoice",
			subscription_proration_date: expect.any(Number),
		});
	});

	it("swaps the price, keeps seats and only applies once paid", async () => {
		setup();
		mockStripe.subscriptions.update.mockResolvedValue({ pending_update: null });
		const { switchToYearly } = await import(
			"@/actions/billing/switch-to-yearly"
		);

		await expect(switchToYearly(quote())).resolves.toEqual({ ok: true });
		expect(mockStripe.invoices.retrieveUpcoming).toHaveBeenCalledWith(
			expect.objectContaining({ subscription_proration_date: NOW }),
		);
		expect(mockStripe.subscriptions.update).toHaveBeenCalledWith("sub_1", {
			items: [{ id: "si_1", price: YEARLY, quantity: 3 }],
			proration_behavior: "always_invoice",
			proration_date: NOW,
			payment_behavior: "pending_if_incomplete",
		});
		expect(revalidatePathMock).toHaveBeenCalled();
	});

	it("reports a declined charge and leaves the plan monthly", async () => {
		setup();
		mockStripe.subscriptions.update.mockResolvedValue({
			pending_update: { expires_at: 1 },
		});
		const { switchToYearly } = await import(
			"@/actions/billing/switch-to-yearly"
		);

		const result = await switchToYearly(quote());

		expect(result.ok).toBe(false);
		expect(revalidatePathMock).not.toHaveBeenCalled();
	});

	it.each([
		["an hour old", { prorationDate: NOW - 3601 }, subscription()],
		["from the future", { prorationDate: NOW + 600 }, subscription()],
		[
			"from before a renewal",
			{ prorationDate: NOW - 60 },
			subscription({ current_period_start: NOW - 10 }),
		],
		["for a different amount", { dueToday: 1000 }, subscription()],
		["malformed", { prorationDate: "soon" }, subscription()],
	])("refuses a quote that is %s", async (_label, overrides, sub) => {
		setup(sub);
		const { switchToYearly } = await import(
			"@/actions/billing/switch-to-yearly"
		);

		const result = await switchToYearly(quote(overrides) as never);

		expect(result.ok).toBe(false);
		expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
	});

	it.each([
		["past due", { status: "past_due" }],
		["canceling", { cancel_at_period_end: true }],
		["another customer", { customer: "cus_other" }],
		[
			"already yearly",
			{
				items: {
					data: [
						{
							id: "si_1",
							quantity: 1,
							price: {
								id: YEARLY,
								product: PRODUCT,
								recurring: { interval: "year" },
							},
						},
					],
				},
			},
		],
		[
			"split across more than one item",
			{
				items: {
					data: [
						{
							id: "si_1",
							quantity: 1,
							price: {
								id: MONTHLY,
								product: PRODUCT,
								recurring: { interval: "month" },
							},
						},
						{
							id: "si_2",
							quantity: 1,
							price: {
								id: "price_addon",
								product: "prod_addon",
								recurring: { interval: "month" },
							},
						},
					],
				},
			},
		],
		[
			"on a legacy monthly price",
			{
				items: {
					data: [
						{
							id: "si_1",
							quantity: 1,
							price: {
								id: "price_legacy_monthly",
								product: PRODUCT,
								recurring: { interval: "month" },
							},
						},
					],
				},
			},
		],
		[
			"a different product",
			{
				items: {
					data: [
						{
							id: "si_1",
							quantity: 1,
							price: {
								id: "price_other",
								product: "prod_other",
								recurring: { interval: "month" },
							},
						},
					],
				},
			},
		],
	])("refuses a subscription that is %s", async (_label, overrides) => {
		setup(subscription(overrides));
		const { switchToYearly, previewYearlySwitch } = await import(
			"@/actions/billing/switch-to-yearly"
		);

		expect((await previewYearlySwitch()).ok).toBe(false);
		expect((await switchToYearly(quote({ quantity: 1 }))).ok).toBe(false);
		expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
		expect(mockStripe.invoices.retrieveUpcoming).not.toHaveBeenCalled();
	});

	it("refuses when the seat count changed since the quote", async () => {
		setup();
		const { switchToYearly } = await import(
			"@/actions/billing/switch-to-yearly"
		);

		const result = await switchToYearly(quote({ quantity: 2 }));

		expect(result.ok).toBe(false);
		expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
	});

	it("refuses when rate limited", async () => {
		setup();
		isRateLimitedMock.mockResolvedValue(true);
		const { switchToYearly } = await import(
			"@/actions/billing/switch-to-yearly"
		);

		expect((await switchToYearly(quote())).ok).toBe(false);
		expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
	});

	it("refuses when signed out", async () => {
		mockGetCurrentUser.mockResolvedValue(null);
		const { switchToYearly } = await import(
			"@/actions/billing/switch-to-yearly"
		);

		expect((await switchToYearly(quote())).ok).toBe(false);
		expect(mockStripe.subscriptions.retrieve).not.toHaveBeenCalled();
	});
});
