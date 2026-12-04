import { STRIPE_PLAN_IDS } from "@cap/utils";
import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ sendEmail: vi.fn() }));

vi.mock("@cap/database", () => ({ db: vi.fn() }));
vi.mock("@cap/database/emails/config", () => ({ sendEmail: mocks.sendEmail }));
vi.mock("@cap/env", () => ({
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
	serverEnv: () => ({
		NEXTAUTH_SECRET: "test-secret",
		WEB_URL: "https://cap.so",
		CHECKOUT_RECOVERY_EMAILS: true,
		STRIPE_SECRET_KEY: "sk_test",
		STRIPE_PUBLISHABLE_KEY: "pk_test",
	}),
}));
vi.mock("@/lib/server-analytics", () => ({ trackServerEvent: vi.fn() }));

import { CheckoutRecovery } from "@cap/database/emails/checkout-recovery";
import { parseCheckoutSource } from "@/lib/checkout/plans";
import {
	type ExpiredCheckoutSession,
	isNewerSession,
	liveRecoveryDeps,
	RECOVERY_COOLDOWN_MS,
	type RecoveryDeps,
	type RecoveryUser,
	recoverExpiredCheckout,
	recoveryCheckoutUrl,
	recoveryTarget,
} from "@/lib/checkout/recovery";
import {
	unsubscribeToken,
	verifyUnsubscribeToken,
} from "@/lib/email-unsubscribe";
import { consentFromContacts } from "@/lib/marketing-consent";

const NOW = new Date("2026-12-04T12:00:00Z");
const DAY = 24 * 60 * 60 * 1000;
const yearlyPrice = STRIPE_PLAN_IDS.development.yearly;

const session = (
	overrides: Partial<ExpiredCheckoutSession> = {},
): ExpiredCheckoutSession => ({
	id: "cs_test_expired",
	mode: "subscription",
	status: "expired",
	created: Math.floor((NOW.getTime() - DAY) / 1000),
	customer: "cus_session",
	metadata: {
		platform: "web",
		checkoutUi: "elements",
		dubCustomerId: "user-1",
	},
	...overrides,
});

const freeUser: RecoveryUser = {
	id: "user-1",
	email: "sam@example.com",
	name: "Sam Example",
	stripeCustomerId: "cus_user",
	stripeSubscriptionStatus: null,
	thirdPartyStripeSubscriptionId: null,
};

type Store = Map<string, { checkoutSessionId: string; sentAt: Date }>;

const fakeDeps = (
	overrides: Partial<RecoveryDeps> = {},
	store: Store = new Map(),
) => {
	const sent: string[] = [];
	const tracked: string[] = [];
	const deps: RecoveryDeps = {
		enabled: () => true,
		environment: "development",
		webUrl: "https://cap.so",
		now: () => NOW,
		lineItems: async () => [{ priceId: yearlyPrice, quantity: 3 }],
		findUser: async (userId, email) =>
			userId === freeUser.id || email === freeUser.email ? freeUser : null,
		hasProSeat: async () => false,
		lastSentAt: async (userId) => store.get(userId)?.sentAt ?? null,
		laterCheckout: async () => null,
		consent: async () => "subscribed",
		claim: async (userId, sessionId, now, cutoff) => {
			const existing = store.get(userId);
			if (existing && existing.sentAt >= cutoff) return false;
			store.set(userId, { checkoutSessionId: sessionId, sentAt: now });
			return true;
		},
		release: async (userId, sessionId) => {
			if (store.get(userId)?.checkoutSessionId === sessionId) {
				store.delete(userId);
			}
		},
		send: async (email) => {
			sent.push(email.checkoutUrl);
			return "sent";
		},
		track: (email) => {
			tracked.push(email.sessionId);
		},
		...overrides,
	};
	return { deps, sent, tracked, store };
};

describe("checkout recovery decision", () => {
	it("emails a free Cap user once with their plan and seats", async () => {
		const { deps, sent, tracked } = fakeDeps();
		const outcome = await recoverExpiredCheckout(session(), deps);
		expect(outcome).toEqual({
			sent: true,
			userId: "user-1",
			target: { plan: "yearly", seats: 3 },
		});
		expect(sent).toEqual([
			"https://cap.so/checkout?plan=yearly&seats=3&source=recovery_email",
		]);
		expect(tracked).toEqual(["cs_test_expired"]);
	});

	it("does nothing while the flag is off", async () => {
		const findUser = vi.fn();
		const { deps, sent } = fakeDeps({ enabled: () => false, findUser });
		expect(await recoverExpiredCheckout(session(), deps)).toEqual({
			sent: false,
			reason: "disabled",
		});
		expect(findUser).not.toHaveBeenCalled();
		expect(sent).toEqual([]);
	});

	it("skips users who are already Pro by subscription, license or seat", async () => {
		for (const overrides of [
			{
				findUser: async () => ({
					...freeUser,
					stripeSubscriptionStatus: "active",
				}),
			},
			{
				findUser: async () => ({
					...freeUser,
					thirdPartyStripeSubscriptionId: "sub_license",
				}),
			},
			{ hasProSeat: async () => true },
		] satisfies Partial<RecoveryDeps>[]) {
			const { deps, sent } = fakeDeps(overrides);
			expect(await recoverExpiredCheckout(session(), deps)).toEqual({
				sent: false,
				reason: "pro",
			});
			expect(sent).toEqual([]);
		}
	});

	it("skips users who completed a checkout or subscription after the session started", async () => {
		const laterCheckout = vi.fn(async () => "purchased" as const);
		const { deps, sent } = fakeDeps({ laterCheckout });
		expect(await recoverExpiredCheckout(session(), deps)).toEqual({
			sent: false,
			reason: "purchased_since",
		});
		expect(laterCheckout).toHaveBeenCalledWith(
			{
				customerIds: ["cus_session", "cus_user"],
				emails: ["sam@example.com"],
			},
			new Date(session().created * 1000),
			"cs_test_expired",
		);
		expect(sent).toEqual([]);
	});

	it("leaves the email to the newest checkout when the user started another one", async () => {
		const { deps, sent } = fakeDeps({ laterCheckout: async () => "newer" });
		expect(await recoverExpiredCheckout(session(), deps)).toEqual({
			sent: false,
			reason: "newer_checkout",
		});
		expect(sent).toEqual([]);
	});

	it("skips users emailed in the last 30 days and allows it after", async () => {
		const store: Store = new Map([
			[
				"user-1",
				{
					checkoutSessionId: "cs_old",
					sentAt: new Date(NOW.getTime() - RECOVERY_COOLDOWN_MS + DAY),
				},
			],
		]);
		const recent = fakeDeps({}, store);
		expect(await recoverExpiredCheckout(session(), recent.deps)).toEqual({
			sent: false,
			reason: "recently_sent",
		});
		expect(recent.sent).toEqual([]);

		store.set("user-1", {
			checkoutSessionId: "cs_old",
			sentAt: new Date(NOW.getTime() - RECOVERY_COOLDOWN_MS - DAY),
		});
		const later = fakeDeps({}, store);
		expect((await recoverExpiredCheckout(session(), later.deps)).sent).toBe(
			true,
		);
		expect(store.get("user-1")?.checkoutSessionId).toBe("cs_test_expired");
	});

	it("skips unsubscribed users and users with no known consent", async () => {
		for (const consent of ["unsubscribed", "unknown"] as const) {
			const { deps, sent } = fakeDeps({ consent: async () => consent });
			expect(await recoverExpiredCheckout(session(), deps)).toEqual({
				sent: false,
				reason: "no_consent",
			});
			expect(sent).toEqual([]);
		}
	});

	it("skips guests without a Cap account but reaches account holders who checked out as a guest", async () => {
		const guest = session({
			customer: null,
			metadata: { platform: "web", guestCheckout: "true" },
			customer_details: { email: "stranger@example.com" },
		});
		const none = fakeDeps();
		expect(await recoverExpiredCheckout(guest, none.deps)).toEqual({
			sent: false,
			reason: "no_user",
		});

		const known = fakeDeps();
		const outcome = await recoverExpiredCheckout(
			{ ...guest, customer_details: { email: "sam@example.com" } },
			known.deps,
		);
		expect(outcome.sent).toBe(true);
	});

	it("ignores sessions that are not a Cap Pro plan", async () => {
		const cases: [ExpiredCheckoutSession, Partial<RecoveryDeps>][] = [
			[session({ mode: "payment" }), {}],
			[
				session({
					metadata: { type: "developer_credits", dubCustomerId: "user-1" },
				}),
				{},
			],
			[
				session(),
				{ lineItems: async () => [{ priceId: "price_x", quantity: 1 }] },
			],
			[
				session(),
				{
					lineItems: async () => [
						{ priceId: yearlyPrice, quantity: 1 },
						{ priceId: "price_addon", quantity: 1 },
					],
				},
			],
		];
		for (const [expired, overrides] of cases) {
			const { deps, sent } = fakeDeps(overrides);
			expect(await recoverExpiredCheckout(expired, deps)).toEqual({
				sent: false,
				reason: "not_pro_checkout",
			});
			expect(sent).toEqual([]);
		}
	});

	it("sends once when Stripe delivers the same event twice, even concurrently", async () => {
		const store: Store = new Map();
		const first = fakeDeps({}, store);
		const second = fakeDeps({}, store);
		const outcomes = await Promise.all([
			recoverExpiredCheckout(session(), first.deps),
			recoverExpiredCheckout(session(), second.deps),
		]);
		expect(outcomes.filter((outcome) => outcome.sent)).toHaveLength(1);
		expect([...first.sent, ...second.sent]).toHaveLength(1);

		const retry = fakeDeps({}, store);
		expect(await recoverExpiredCheckout(session(), retry.deps)).toEqual({
			sent: false,
			reason: "recently_sent",
		});
		expect(retry.sent).toEqual([]);
	});

	it("releases its claim when sending fails so Stripe's retry can send", async () => {
		const store: Store = new Map();
		const failing = fakeDeps(
			{
				send: async () => {
					throw new Error("provider down");
				},
			},
			store,
		);
		await expect(
			recoverExpiredCheckout(session(), failing.deps),
		).rejects.toThrow("provider down");
		expect(store.size).toBe(0);
		expect(failing.tracked).toEqual([]);

		const retry = fakeDeps({}, store);
		expect((await recoverExpiredCheckout(session(), retry.deps)).sent).toBe(
			true,
		);
	});
});

describe("newer checkout ordering", () => {
	it("lets exactly one of two same-second checkouts send", () => {
		const a = { id: "cs_a", created: 100 };
		const b = { id: "cs_b", created: 100 };
		expect(isNewerSession(b, a.created, a.id)).toBe(true);
		expect(isNewerSession(a, b.created, b.id)).toBe(false);
		expect(isNewerSession({ id: "cs_0", created: 101 }, 100, "cs_z")).toBe(
			true,
		);
		expect(isNewerSession({ id: "cs_z", created: 99 }, 100, "cs_a")).toBe(
			false,
		);
		expect(isNewerSession(a, a.created, a.id)).toBe(false);
	});
});

describe("checkout recovery link", () => {
	it("rebuilds the plan and seats from the expired session", () => {
		expect(
			recoveryTarget([{ priceId: yearlyPrice, quantity: 4 }], "development"),
		).toEqual({ plan: "yearly", seats: 4 });
		expect(
			recoveryTarget(
				[{ priceId: STRIPE_PLAN_IDS.development.monthly, quantity: null }],
				"development",
			),
		).toEqual({ plan: "monthly", seats: 1 });
		expect(
			recoveryTarget([{ priceId: yearlyPrice, quantity: 4 }], "production"),
		).toBe(null);
		expect(
			recoveryCheckoutUrl("https://cap.so", { plan: "monthly", seats: 1 }),
		).toBe(
			"https://cap.so/checkout?plan=monthly&seats=1&source=recovery_email",
		);
	});

	it("only accepts the recovery source tag", () => {
		expect(parseCheckoutSource("recovery_email")).toBe("recovery_email");
		expect(parseCheckoutSource("anything")).toBe(null);
		expect(parseCheckoutSource(undefined)).toBe(null);
	});
});

describe("checkout recovery email", () => {
	beforeEach(() => mocks.sendEmail.mockReset());

	it("reads like a short note from Richie", () => {
		const html = renderToStaticMarkup(
			CheckoutRecovery({
				email: "sam@example.com",
				firstName: "Sam",
				plan: "yearly",
				seats: 3,
				checkoutUrl: "https://cap.so/checkout?plan=yearly&seats=3",
				unsubscribeUrl: "https://cap.so/email/unsubscribe?u=user-1&t=x",
			}),
		);
		expect(html).toContain("Hey Sam,");
		expect(html).toContain("the yearly plan for 3 seats");
		expect(html).toContain("Cheers,<br/>Richie");
		expect(html).toContain(
			'href="https://cap.so/checkout?plan=yearly&amp;seats=3"',
		);
		expect(html).toContain(
			'href="https://cap.so/email/unsubscribe?u=user-1&amp;t=x"',
		);
		expect(html).not.toContain("RESEND_UNSUBSCRIBE_URL");
		expect(html).not.toMatch(/—/);

		const anonymous = renderToStaticMarkup(
			CheckoutRecovery({
				email: "sam@example.com",
				plan: "monthly",
				seats: 1,
				checkoutUrl: "https://cap.so/checkout",
				unsubscribeUrl: "https://cap.so/email/unsubscribe",
			}),
		);
		expect(anonymous).toContain("Hey,");
		expect(anonymous).toContain("the monthly plan,");
	});

	it("sends as a marketing email with one-click unsubscribe and an idempotency key", async () => {
		mocks.sendEmail.mockResolvedValueOnce({ data: { id: "e-1" }, error: null });
		const { send } = liveRecoveryDeps();
		expect(
			await send({
				sessionId: "cs_test_expired",
				user: freeUser,
				target: { plan: "yearly", seats: 3 },
				checkoutUrl: "https://cap.so/checkout?plan=yearly&seats=3",
				unsubscribeUrl: "https://cap.so/email/unsubscribe?u=user-1&t=x",
				oneClickUnsubscribeUrl:
					"https://cap.so/api/email/unsubscribe?u=user-1&t=x",
			}),
		).toBe("sent");
		expect(mocks.sendEmail).toHaveBeenCalledWith(
			expect.objectContaining({
				email: "sam@example.com",
				marketing: true,
				idempotencyKey: "checkout-recovery/cs_test_expired",
				headers: {
					"List-Unsubscribe":
						"<https://cap.so/api/email/unsubscribe?u=user-1&t=x>",
					"List-Unsubscribe-Post": "List-Unsubscribe=One-Click",
				},
			}),
		);
	});

	it("reports an unconfigured sender instead of throwing, and throws on rejections", async () => {
		const email = {
			sessionId: "cs_1",
			user: freeUser,
			target: { plan: "monthly" as const, seats: 1 },
			checkoutUrl: "https://cap.so/checkout",
			unsubscribeUrl: "https://cap.so/email/unsubscribe",
			oneClickUnsubscribeUrl: "https://cap.so/api/email/unsubscribe",
		};
		const { send } = liveRecoveryDeps();
		mocks.sendEmail.mockResolvedValueOnce({
			data: null,
			error: { name: "email_not_configured", message: "off" },
		});
		expect(await send(email)).toBe("unavailable");
		mocks.sendEmail.mockResolvedValueOnce({
			data: null,
			error: { name: "rate_limit_exceeded", message: "slow down" },
		});
		await expect(send(email)).rejects.toThrow("rate_limit_exceeded");
	});
});

describe("unsubscribe links and consent", () => {
	it("only accepts a token signed for that user", () => {
		const token = unsubscribeToken("user-1");
		expect(verifyUnsubscribeToken("user-1", token)).toBe(true);
		expect(verifyUnsubscribeToken("user-2", token)).toBe(false);
		expect(verifyUnsubscribeToken("user-1", `${token}x`)).toBe(false);
		expect(verifyUnsubscribeToken("user-1", undefined)).toBe(false);
		expect(verifyUnsubscribeToken(undefined, token)).toBe(false);
	});

	it("treats only an explicitly subscribed Loops contact as consent", () => {
		const onList = { mailingLists: { list_1: true } };
		expect(
			consentFromContacts([{ subscribed: true, ...onList }], "list_1"),
		).toBe("subscribed");
		expect(
			consentFromContacts([{ subscribed: false, ...onList }], "list_1"),
		).toBe("unsubscribed");
		expect(
			consentFromContacts(
				[{ subscribed: true, mailingLists: { list_1: false } }],
				"list_1",
			),
		).toBe("unsubscribed");
		expect(
			consentFromContacts(
				[{ subscribed: true, capConsent: "suppressed", ...onList }],
				"list_1",
			),
		).toBe("unsubscribed");
		expect(
			consentFromContacts([{ subscribed: true, ...onList }], undefined),
		).toBe("unknown");
		expect(consentFromContacts([], "list_1")).toBe("unknown");
		expect(
			consentFromContacts(
				[
					{ subscribed: true, ...onList },
					{ subscribed: true, ...onList },
				],
				"list_1",
			),
		).toBe("unknown");
	});
});
