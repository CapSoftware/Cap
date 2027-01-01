import { nanoId } from "@cap/database/helpers";
import * as Db from "@cap/database/schema";
import { Organisation, User } from "@cap/web-domain";
import { inArray } from "drizzle-orm";
import type { MySql2Database } from "drizzle-orm/mysql2";
import { expect, it, vi } from "vitest";
import { acceptRetentionDiscount } from "@/actions/billing/cancel-flow";
import { DISCOUNT_OFFER_WINDOW_MS, RETENTION_COUPONS } from "@/lib/cancel-flow";
import { hasTestDatabase, withTestDatabase } from "./test-database";

let database: MySql2Database;
let viewer: User.UserId;
vi.mock("@cap/database", () => ({ db: () => database }));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: viewer }),
}));
vi.mock("@cap/env", () => ({ serverEnv: () => ({ CAP_CANCEL_FLOW: true }) }));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@cap/database/emails/config", () => ({}));
vi.mock("@cap/database/emails/feedback", () => ({}));
vi.mock("@/lib/free-plan-impact", () => ({}));
vi.mock("@/lib/paused-plan", () => ({}));
vi.mock("@/lib/billing/void-open-invoices", () => ({}));
vi.mock("@/lib/checkout/plans", () => ({ planPriceId: () => "monthly" }));
vi.mock("@/lib/rate-limit", () => ({
	isRateLimited: async () => false,
	RATE_LIMIT_IDS: { CHECKOUT: "checkout" },
}));
const { discounts, update } = vi.hoisted(() => {
	const discounts = new Map<string, { coupon: { id: string } }>();
	const update = vi.fn(
		async (
			id: string,
			params: { coupon: string; cancel_at_period_end: boolean },
		) => {
			discounts.set(id, { coupon: { id: params.coupon } });
			return {};
		},
	);
	return { discounts, update };
});
vi.mock("@cap/utils", () => ({
	isProSubscription: () => true,
	stripe: () => ({
		coupons: { retrieve: async () => ({}) },
		subscriptions: {
			retrieve: async (id: string) => ({
				id,
				discount: discounts.get(id) ?? null,
				customer: id.replace(/^sub_/, "cus_"),
				status: "active",
				collection_method: "charge_automatically",
				items: {
					data: [
						{ price: { id: "monthly", recurring: { interval: "month" } } },
					],
				},
			}),
			update,
		},
	}),
}));

it.runIf(hasTestDatabase)(
	"applies a current retention offer only to its subscriber",
	() =>
		withTestDatabase(async (db) => {
			database = db;
			const current = User.UserId.make(nanoId());
			const expired = User.UserId.make(nanoId());
			const unoffered = User.UserId.make(nanoId());
			const mismatched = User.UserId.make(nanoId());
			const ids = [current, expired, unoffered, mismatched];
			await db.insert(Db.users).values(
				ids.map((id) => ({
					id,
					email: `${id}@example.com`,
					activeOrganizationId: Organisation.OrganisationId.make(nanoId()),
					stripeSubscriptionId: `sub_${id}`,
					stripeCustomerId: id === mismatched ? `cus_${nanoId()}` : `cus_${id}`,
				})),
			);
			await db.insert(Db.subscriptionRetention).values([
				{ userId: current, discountOfferedAt: new Date() },
				{
					userId: expired,
					discountOfferedAt: new Date(
						Date.now() - 2 * DISCOUNT_OFFER_WINDOW_MS,
					),
				},
				{ userId: unoffered, discountOfferedAt: null },
				{ userId: mismatched, discountOfferedAt: new Date() },
			]);
			const read = () =>
				db
					.select()
					.from(Db.subscriptionRetention)
					.where(inArray(Db.subscriptionRetention.userId, ids))
					.orderBy(Db.subscriptionRetention.userId);
			const before = await read();
			for (const id of [unoffered, expired, mismatched]) {
				viewer = id;
				expect((await acceptRetentionDiscount()).ok).toBe(false);
				expect(await read()).toEqual(before);
				expect(update).not.toHaveBeenCalled();
			}
			viewer = current;
			expect((await acceptRetentionDiscount()).ok).toBe(true);
			const redeemed = await read();
			expect((await acceptRetentionDiscount()).ok).toBe(true);
			expect(await read()).toEqual(redeemed);
			expect(update).toHaveBeenCalledExactlyOnceWith(`sub_${current}`, {
				coupon: RETENTION_COUPONS.month.id,
				cancel_at_period_end: false,
			});
			expect(await read()).toEqual(
				before.map((row) =>
					row.userId === current
						? {
								...row,
								discountClaimedAt: expect.any(Date),
								discountRedeemedAt: expect.any(Date),
								discountCouponId: RETENTION_COUPONS.month.id,
								updatedAt: expect.any(Date),
							}
						: row,
				),
			);
		}),
);
