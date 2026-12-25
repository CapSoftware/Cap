import { getCurrentUser } from "@cap/database/auth/session";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mockDb = {
	select: vi.fn(),
	from: vi.fn(),
	where: vi.fn(),
	limit: vi.fn(),
};

const mockStripe = {
	subscriptions: { retrieve: vi.fn() },
};

vi.mock("@cap/database", () => ({ db: () => mockDb }));

vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: vi.fn(),
}));

vi.mock("@cap/database/schema", () => ({
	organizations: { id: "organizationId" },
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

describe("getSubscriptionDetails", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		mockDb.select.mockReturnValue(mockDb);
		mockDb.from.mockReturnValue(mockDb);
		mockDb.where.mockReturnValue(mockDb);
		mockDb.limit
			.mockResolvedValueOnce([{ id: "org-1", ownerId: "owner-1" }])
			.mockResolvedValueOnce([
				{ stripeCustomerId: "cus_1", stripeSubscriptionId: "sub_1" },
			]);
		(getCurrentUser as ReturnType<typeof vi.fn>).mockResolvedValue({
			id: "owner-1",
		});
	});

	it("reports the currency the subscription is billed in, not the price's default", async () => {
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			status: "active",
			currency: "gbp",
			cancel_at_period_end: false,
			current_period_end: 1_800_000_000,
			metadata: {},
			items: {
				data: [
					{
						quantity: 2,
						price: {
							id: "price_pro_monthly",
							currency: "usd",
							billing_scheme: "per_unit",
							unit_amount: 1200,
							recurring: { interval: "month" },
						},
					},
				],
			},
		});

		const { getSubscriptionDetails } = await import(
			"@/actions/organization/get-subscription-details"
		);
		const details = await getSubscriptionDetails("org-1" as never);

		expect(details).toMatchObject({
			currency: "gbp",
			pricePerSeat: 12,
			currentQuantity: 2,
		});
	});

	const MONTHLY = "price_1S2akxFJxA1XpeSsfoAUUbpJ";

	it.each([
		["the current monthly price", {}, true],
		["a legacy monthly price", { priceId: "price_legacy_monthly" }, false],
		[
			"the yearly price",
			{ priceId: "price_1S2al7FJxA1XpeSsJCI5Z2UD", interval: "year" },
			false,
		],
		["set to cancel", { cancel_at_period_end: true }, false],
		["past due", { status: "past_due" }, false],
		["more than one item", { extraItem: true }, false],
	])("offers the yearly switch for %s", async (_label, overrides, expected) => {
		const {
			priceId = MONTHLY,
			interval = "month",
			extraItem = false,
			...subscription
		} = overrides as {
			priceId?: string;
			interval?: string;
			extraItem?: boolean;
		};
		const item = {
			quantity: 1,
			price: {
				id: priceId,
				currency: "usd",
				billing_scheme: "per_unit",
				unit_amount: 1200,
				recurring: { interval },
			},
		};
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			id: "sub_1",
			customer: "cus_1",
			status: "active",
			currency: "usd",
			cancel_at_period_end: false,
			current_period_end: 1_800_000_000,
			metadata: {},
			items: { data: extraItem ? [item, { ...item }] : [item] },
			...subscription,
		});

		const { getSubscriptionDetails } = await import(
			"@/actions/organization/get-subscription-details"
		);
		const details = await getSubscriptionDetails("org-1" as never);

		expect(details?.canSwitchToYearly).toBe(expected);
	});

	const yearly = {
		id: "sub_1",
		customer: "cus_1",
		status: "active",
		currency: "usd",
		cancel_at_period_end: false,
		current_period_start: 1_775_088_000,
		current_period_end: 1_806_624_000,
		items: {
			data: [
				{
					quantity: 1,
					price: {
						id: "price_1S2al7FJxA1XpeSsJCI5Z2UD",
						currency: "usd",
						billing_scheme: "per_unit",
						unit_amount: 14400,
						recurring: { interval: "year" },
					},
				},
			],
		},
	};

	it("shows a plan paused outside Cap exactly as an active plan", async () => {
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			...yearly,
			pause_collection: { behavior: "keep_as_draft", resumes_at: null },
			metadata: {},
		});

		const { getSubscriptionDetails } = await import(
			"@/actions/organization/get-subscription-details"
		);
		const details = await getSubscriptionDetails("org-1" as never);

		expect(details).toMatchObject({
			status: "active",
			pause: null,
			collectionPaused: true,
		});
	});

	it("reports a pause chosen in Cap once its paid period has ended", async () => {
		mockStripe.subscriptions.retrieve.mockResolvedValue({
			...yearly,
			pause_collection: { behavior: "void", resumes_at: 1_811_000_000 },
			metadata: { cap_pause_starts_at: String(yearly.current_period_start) },
		});

		const { getSubscriptionDetails } = await import(
			"@/actions/organization/get-subscription-details"
		);
		const details = await getSubscriptionDetails("org-1" as never);

		expect(details?.pause).toEqual({
			started: true,
			startsAt: yearly.current_period_start,
			resumesAt: 1_811_000_000,
		});
	});
});
