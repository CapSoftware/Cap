import { capPauseStartsAt, proEntitlementStatus, userIsPro } from "@cap/utils";
import { describe, expect, it, vi } from "vitest";

vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: true },
	serverEnv: () => ({}),
}));

import {
	addUtcMonths,
	cancelFlowOpen,
	cancelsImmediately,
	DISCOUNT_CLAIM_STALE_MS,
	discountOfferOpen,
	offerFor,
	pauseWindow,
	retentionEligibility,
} from "@/lib/cancel-flow";

const MONTHLY = "price_monthly";
const DAY = 24 * 60 * 60;
const at = (iso: string) => Math.floor(Date.parse(iso) / 1000);

const subscription = (overrides: Record<string, unknown> = {}) => ({
	status: "active" as const,
	cancel_at_period_end: false,
	pause_collection: null,
	discount: null,
	schedule: null,
	collection_method: "charge_automatically" as const,
	items: {
		data: [
			{ quantity: 1, price: { id: MONTHLY, recurring: { interval: "month" } } },
		],
	},
	...overrides,
});

const context = {
	monthlyPriceId: MONTHLY,
	discountUsed: false,
	customerHasDiscount: false,
	otherSeatHolders: false,
};

describe("retentionEligibility", () => {
	it("offers everything to a plain one-seat monthly plan", () => {
		expect(retentionEligibility(subscription(), context)).toEqual({
			interval: "month",
			canPause: true,
			canDiscount: true,
			canSwitchToYearly: true,
		});
	});

	it("never stacks the discount on an existing one or offers it twice", () => {
		const discounted = subscription({
			discount: { coupon: { id: "CAPFRIDAY" } },
		});
		expect(retentionEligibility(discounted, context).canDiscount).toBe(false);
		expect(
			retentionEligibility(subscription(), {
				...context,
				customerHasDiscount: true,
			}).canDiscount,
		).toBe(false);
		expect(
			retentionEligibility(subscription(), { ...context, discountUsed: true })
				.canDiscount,
		).toBe(false);
	});

	it("only pauses solo monthly plans nobody else holds a seat on", () => {
		const twoSeats = subscription({
			items: {
				data: [
					{
						quantity: 2,
						price: { id: MONTHLY, recurring: { interval: "month" } },
					},
				],
			},
		});
		expect(retentionEligibility(twoSeats, context).canPause).toBe(false);
		expect(
			retentionEligibility(subscription(), {
				...context,
				otherSeatHolders: true,
			}).canPause,
		).toBe(false);

		const yearly = subscription({
			items: {
				data: [
					{
						quantity: 1,
						price: { id: "price_yearly", recurring: { interval: "year" } },
					},
				],
			},
		});
		expect(retentionEligibility(yearly, context)).toEqual({
			interval: "year",
			canPause: false,
			canDiscount: true,
			canSwitchToYearly: false,
		});
	});

	it("still lets a canceling plan take the discount but not pause or switch", () => {
		const canceling = subscription({ cancel_at_period_end: true });
		expect(retentionEligibility(canceling, context)).toMatchObject({
			canPause: false,
			canDiscount: true,
			canSwitchToYearly: false,
		});
		expect(cancelFlowOpen(canceling)).toBe(false);
	});

	it("offers nothing to trials, paused plans or plans with a schedule", () => {
		for (const sub of [
			subscription({ status: "trialing" }),
			subscription({ pause_collection: { behavior: "void", resumes_at: 1 } }),
			subscription({ schedule: "sub_sched_1" }),
		]) {
			expect(retentionEligibility(sub, context)).toMatchObject({
				canPause: false,
				canDiscount: false,
				canSwitchToYearly: false,
			});
		}
		expect(cancelFlowOpen(subscription({ status: "trialing" }))).toBe(true);
	});

	it("lets a plan with a failed renewal cancel now, with no offers", () => {
		for (const sub of [
			subscription({ status: "past_due" }),
			subscription({ status: "past_due", cancel_at_period_end: true }),
			subscription({ status: "unpaid" }),
		]) {
			expect(cancelsImmediately(sub)).toBe(true);
			expect(cancelFlowOpen(sub)).toBe(true);
			expect(retentionEligibility(sub, context)).toMatchObject({
				canPause: false,
				canDiscount: false,
				canSwitchToYearly: false,
			});
		}
		expect(cancelsImmediately(subscription())).toBe(false);
	});
});

describe("offerFor", () => {
	const all = { canPause: true, canDiscount: true, canSwitchToYearly: true };

	it("tailors one offer to each reason", () => {
		expect(offerFor("unused", all)).toMatchObject({
			pause: true,
			discount: true,
			yearly: false,
		});
		expect(offerFor("too_expensive", all)).toMatchObject({
			pause: false,
			discount: true,
			yearly: true,
		});
		expect(offerFor("broken", all)).toMatchObject({
			help: true,
			discount: true,
			pause: false,
		});
		expect(offerFor("switching", all)).toMatchObject({
			tool: true,
			discount: true,
		});
		expect(offerFor("other", all)).toEqual({
			pause: false,
			discount: false,
			yearly: false,
			help: false,
			tool: false,
		});
	});

	it("drops offers the plan isn't eligible for", () => {
		const none = {
			canPause: false,
			canDiscount: false,
			canSwitchToYearly: false,
		};
		expect(offerFor("unused", none)).toMatchObject({
			pause: false,
			discount: false,
		});
		expect(offerFor("broken", none)).toMatchObject({
			help: true,
			discount: false,
		});
	});
});

describe("pauseWindow", () => {
	it("starts when the paid period ends and resumes a day before the renewal it collects", () => {
		const periodEnd = at("2027-01-15T10:00:00Z");
		expect(pauseWindow(periodEnd, 2)).toEqual({
			startsAt: periodEnd,
			renewsAt: at("2027-03-15T10:00:00Z"),
			resumesAt: at("2027-03-15T10:00:00Z") - DAY,
		});
	});

	it("clamps to the end of shorter months like Stripe's billing anchor", () => {
		expect(addUtcMonths(at("2027-01-31T00:00:00Z"), 1)).toBe(
			at("2027-02-28T00:00:00Z"),
		);
		expect(addUtcMonths(at("2027-01-31T00:00:00Z"), 3)).toBe(
			at("2027-04-30T00:00:00Z"),
		);
		expect(addUtcMonths(at("2027-11-30T00:00:00Z"), 3)).toBe(
			at("2028-02-29T00:00:00Z"),
		);
	});
});

describe("proEntitlementStatus", () => {
	const paused = (currentPeriodStart: number, startsAt?: number) => ({
		status: "active",
		current_period_start: currentPeriodStart,
		pause_collection: { resumes_at: currentPeriodStart + 60 * DAY },
		metadata: (startsAt === undefined
			? {}
			: { cap_pause_starts_at: String(startsAt) }) as Record<string, string>,
	});

	it("keeps Pro until the paid period ends, then reports paused", () => {
		const startsAt = at("2027-02-01T00:00:00Z");
		expect(
			proEntitlementStatus(paused(at("2027-01-01T00:00:00Z"), startsAt)),
		).toBe("active");
		expect(proEntitlementStatus(paused(startsAt, startsAt))).toBe("paused");
		expect(userIsPro({ stripeSubscriptionStatus: "paused" })).toBe(false);
	});

	it("keeps the status of a pause set outside Cap", () => {
		expect(proEntitlementStatus(paused(at("2027-01-01T00:00:00Z")))).toBe(
			"active",
		);
		const paidYearDraftPause = {
			status: "active",
			current_period_start: at("2026-04-02T00:00:00Z"),
			pause_collection: { behavior: "keep_as_draft", resumes_at: null },
			metadata: {},
		};
		expect(proEntitlementStatus(paidYearDraftPause)).toBe("active");
		expect(capPauseStartsAt(paidYearDraftPause)).toBeNull();
		expect(
			proEntitlementStatus({
				...paidYearDraftPause,
				metadata: { cap_pause_starts_at: "not-a-date" },
			}),
		).toBe("active");
		expect(userIsPro({ stripeSubscriptionStatus: "active" })).toBe(true);
	});

	it("passes every unpaused status through unchanged", () => {
		for (const status of ["active", "trialing", "past_due", "canceled"]) {
			expect(
				proEntitlementStatus({
					status,
					current_period_start: 0,
					pause_collection: null,
					metadata: {},
				}),
			).toBe(status);
		}
	});
});

describe("discountOfferOpen", () => {
	const NOW = Date.parse("2027-01-10T12:00:00Z");
	const ago = (ms: number) => new Date(NOW - ms);
	const record = (overrides: Record<string, Date | null> = {}) => ({
		discountOfferedAt: ago(60_000),
		discountClaimedAt: null,
		discountRedeemedAt: null,
		...overrides,
	});

	it("stays open for the sitting it was offered in, then never again", () => {
		expect(discountOfferOpen(null, NOW)).toBe(true);
		expect(discountOfferOpen(record(), NOW)).toBe(true);
		expect(
			discountOfferOpen(
				record({ discountOfferedAt: ago(25 * 60 * 60 * 1000) }),
				NOW,
			),
		).toBe(false);
	});

	it("closes once redeemed and while a claim is in flight", () => {
		expect(
			discountOfferOpen(record({ discountRedeemedAt: ago(1000) }), NOW),
		).toBe(false);
		expect(
			discountOfferOpen(record({ discountClaimedAt: ago(1000) }), NOW),
		).toBe(false);
	});

	it("reopens a claim that never reached Stripe", () => {
		expect(
			discountOfferOpen(
				record({
					discountOfferedAt: ago(48 * 60 * 60 * 1000),
					discountClaimedAt: ago(DISCOUNT_CLAIM_STALE_MS + 1000),
				}),
				NOW,
			),
		).toBe(true);
		expect(
			discountOfferOpen(
				record({
					discountClaimedAt: ago(DISCOUNT_CLAIM_STALE_MS + 1000),
					discountRedeemedAt: ago(1000),
				}),
				NOW,
			),
		).toBe(false);
	});
});
