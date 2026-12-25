import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	isRateLimited: vi.fn(),
	subscriptions: vi.fn(),
	enabled: vi.fn(() => true),
}));

vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	return { db: () => drizzle(mocks.query) };
});
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => ({ VERCEL_ENV: "development" }),
}));
vi.mock("next/headers", () => ({ headers: async () => new Headers() }));
vi.mock("@/lib/checkout/enabled", () => ({
	customCheckoutEnabled: mocks.enabled,
}));
vi.mock("@/lib/checkout/stripe", () => ({
	checkoutStripe: () => ({ subscriptions: { list: mocks.subscriptions } }),
}));
vi.mock("@/lib/rate-limit", () => ({
	isRateLimited: mocks.isRateLimited,
	RATE_LIMIT_IDS: { GUEST_CHECKOUT: "guest-checkout" },
}));

import { checkGuestCheckoutEmail } from "@/actions/billing/guest-email";

type Account = {
	stripeCustomerId?: string | null;
	stripeSubscriptionStatus?: string | null;
	thirdPartyStripeSubscriptionId?: string | null;
	proSeat?: boolean;
};

function setup(account: Account | null) {
	mocks.query.mockImplementation(async (query: string) => {
		if (query.includes("from `users`")) {
			return {
				rows: account
					? [
							[
								"user-1",
								account.stripeCustomerId ?? null,
								account.stripeSubscriptionStatus ?? null,
								account.thirdPartyStripeSubscriptionId ?? null,
							],
						]
					: [],
			};
		}
		if (query.includes("from `organization_members`")) {
			return { rows: account?.proSeat ? [["member-1"]] : [] };
		}
		throw new Error(`unexpected query: ${query}`);
	});
}

const subscription = (status: string) => ({
	status,
	items: { data: [{ price: { id: "price_pro", product: "prod_pro" } }] },
	metadata: {},
});

describe("checkGuestCheckoutEmail", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		mocks.enabled.mockReturnValue(true);
		mocks.isRateLimited.mockResolvedValue(false);
		mocks.subscriptions.mockResolvedValue({ data: [] });
	});

	it("blocks an account on its own paid subscription", async () => {
		setup({ stripeSubscriptionStatus: "active" });

		await expect(
			checkGuestCheckoutEmail({ email: "  Buyer@Example.com " }),
		).resolves.toEqual({ ok: false });

		const [lookup, params] = mocks.query.mock.calls[0] ?? [];
		expect(lookup).toContain("where `users`.`email` = ?");
		expect(params).toContain("buyer@example.com");
		expect(mocks.subscriptions).not.toHaveBeenCalled();
	});

	it("blocks an account with a team Pro seat", async () => {
		setup({ proSeat: true });

		await expect(
			checkGuestCheckoutEmail({ email: "member@example.com" }),
		).resolves.toEqual({ ok: false });

		const seatLookup = mocks.query.mock.calls.find(([query]) =>
			String(query).includes("from `organization_members`"),
		);
		expect(seatLookup?.[0]).toContain("`organization_members`.`userId` = ?");
		expect(seatLookup?.[0]).toContain(
			"`organization_members`.`hasProSeat` = ?",
		);
	});

	it("blocks an account whose Stripe customer has a live Pro subscription", async () => {
		setup({ stripeCustomerId: "cus_1", stripeSubscriptionStatus: "canceled" });
		mocks.subscriptions.mockResolvedValue({ data: [subscription("active")] });

		await expect(
			checkGuestCheckoutEmail({ email: "buyer@example.com" }),
		).resolves.toEqual({ ok: false });
		expect(mocks.subscriptions).toHaveBeenCalledWith({
			customer: "cus_1",
			limit: 100,
		});
	});

	it("allows a free account", async () => {
		setup({ stripeCustomerId: "cus_1" });
		mocks.subscriptions.mockResolvedValue({ data: [subscription("canceled")] });

		await expect(
			checkGuestCheckoutEmail({ email: "free@example.com" }),
		).resolves.toEqual({ ok: true });
	});

	it("allows an email with no account", async () => {
		setup(null);

		await expect(
			checkGuestCheckoutEmail({ email: "new@example.com" }),
		).resolves.toEqual({ ok: true });
		expect(mocks.query).toHaveBeenCalledTimes(1);
	});

	it("lets checkout continue when the check fails", async () => {
		mocks.query.mockRejectedValue(new Error("connection reset"));
		const log = vi.spyOn(console, "error").mockImplementation(() => {});

		await expect(
			checkGuestCheckoutEmail({ email: "buyer@example.com" }),
		).resolves.toEqual({ ok: true });
		expect(JSON.stringify(log.mock.calls)).not.toContain("buyer@example.com");
		log.mockRestore();
	});

	it("skips the lookup when rate limited", async () => {
		setup({ stripeSubscriptionStatus: "active" });
		mocks.isRateLimited.mockResolvedValue(true);

		await expect(
			checkGuestCheckoutEmail({ email: "buyer@example.com" }),
		).resolves.toEqual({ ok: true });
		expect(mocks.isRateLimited).toHaveBeenCalledWith("guest-checkout", {
			headers: expect.any(Headers),
		});
		expect(mocks.query).not.toHaveBeenCalled();
	});

	it("ignores malformed input without a lookup", async () => {
		for (const email of ["", "not-an-email", `${"a".repeat(300)}@x.com`]) {
			await expect(checkGuestCheckoutEmail({ email })).resolves.toEqual({
				ok: true,
			});
		}
		await expect(
			checkGuestCheckoutEmail({ email: 42 as unknown as string }),
		).resolves.toEqual({ ok: true });
		expect(mocks.isRateLimited).not.toHaveBeenCalled();
		expect(mocks.query).not.toHaveBeenCalled();
	});
});
