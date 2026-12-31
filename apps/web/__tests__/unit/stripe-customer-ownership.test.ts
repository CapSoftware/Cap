import {
	developerCreditAccounts,
	organizationSso,
	users,
} from "@cap/database/schema";
import { User } from "@cap/web-domain";
import type { SQL } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import { NextRequest } from "next/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mysqlDialect = new MySqlDialect();

function compileCondition(condition: unknown) {
	return mysqlDialect.sqlToQuery(condition as SQL);
}

const mocks = vi.hoisted(() => ({
	getCurrentUser: vi.fn(),
	stripe: {
		customers: {
			list: vi.fn(),
			update: vi.fn(),
			create: vi.fn(),
		},
		subscriptions: {
			list: vi.fn(),
		},
		billingPortal: {
			sessions: {
				create: vi.fn(),
			},
		},
	},
	dbState: {
		otherUsers: new Map<string, string>(),
		otherSso: new Map<string, string>(),
		otherDevAccounts: new Map<string, string>(),
		usersById: new Map<
			string,
			{
				id: string;
				email: string;
				name: string | null;
				lastName: string | null;
				stripeCustomerId: string | null;
				stripeSubscriptionId: string | null;
				stripeSubscriptionStatus: string | null;
				inviteQuota: number;
			}
		>(),
		concurrentStripeCustomerId: null as string | null,
		selectCount: 0,
	},
}));

function createFakeDb() {
	return {
		select() {
			mocks.dbState.selectCount += 1;
			let table: unknown;
			return {
				from(fromTable: unknown) {
					table = fromTable;
					return {
						where(condition: unknown) {
							return {
								limit: async () => {
									const { sql, params } = compileCondition(condition);
									if (table === users) {
										if (sql.includes("`stripeCustomerId` = ?")) {
											const [customerId, excludedUserId] = params;
											const ownerId =
												typeof customerId === "string"
													? mocks.dbState.otherUsers.get(customerId)
													: undefined;
											return ownerId && ownerId !== excludedUserId
												? [{ id: ownerId }]
												: [];
										}
										const [userId] = params;
										const row =
											typeof userId === "string"
												? mocks.dbState.usersById.get(userId)
												: undefined;
										return row ? [row] : [];
									}
									if (table === organizationSso) {
										const [customerId, excludedUserId] = params;
										const ownerId =
											typeof customerId === "string"
												? mocks.dbState.otherSso.get(customerId)
												: undefined;
										return ownerId && ownerId !== excludedUserId
											? [{ organizationId: "org_other" }]
											: [];
									}
									if (table === developerCreditAccounts) {
										const [customerId, excludedUserId] = params;
										const ownerId =
											typeof customerId === "string"
												? mocks.dbState.otherDevAccounts.get(customerId)
												: undefined;
										return ownerId && ownerId !== excludedUserId
											? [{ id: "dev_acct_other" }]
											: [];
									}
									return [];
								},
							};
						},
					};
				},
			};
		},
		update(table: unknown) {
			return {
				set(values: Record<string, unknown>) {
					return {
						where: async (condition: unknown) => {
							if (table !== users) return;
							const { sql, params } = compileCondition(condition);
							const [userId, expectedCustomerId] = params;
							const row =
								typeof userId === "string"
									? mocks.dbState.usersById.get(userId)
									: undefined;
							if (!row) return;
							if (
								mocks.dbState.concurrentStripeCustomerId &&
								!row.stripeCustomerId &&
								typeof values.stripeCustomerId === "string"
							) {
								row.stripeCustomerId = mocks.dbState.concurrentStripeCustomerId;
								return;
							}
							if (
								sql.includes("`stripeCustomerId` is null") &&
								row.stripeCustomerId !== null
							) {
								return;
							}
							if (
								sql.includes("`stripeCustomerId` = ?") &&
								row.stripeCustomerId !== expectedCustomerId
							) {
								return;
							}
							Object.assign(row, values);
						},
					};
				},
			};
		},
	};
}

const fakeDb = createFakeDb();

vi.mock("@cap/database", () => ({
	db: () => fakeDb,
}));

vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: mocks.getCurrentUser,
}));

vi.mock("@cap/database/auth/request-site", () => ({
	isCrossSiteCookieWrite: () => false,
}));

vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		WEB_URL: "https://cap.test",
	}),
}));

vi.mock("@cap/utils", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@cap/utils")>();
	return {
		...actual,
		stripe: () => mocks.stripe,
	};
});

import {
	ensureUserStripeCustomer,
	orderStripeCustomerCandidates,
	provisionStripeCustomer,
} from "@cap/database/auth/stripe-customer";
import { manageBilling } from "@/actions/organization/manage-billing";
import { POST as manageBillingRoute } from "@/app/api/settings/billing/manage/route";
import { ensureStripeCustomerId } from "@/lib/checkout/customer";
import { ensureDeveloperStripeCustomer } from "@/lib/developer-stripe-customer";

const makeUser = (
	overrides: Partial<{
		id: string;
		email: string;
		name: string | null;
		lastName: string | null;
		stripeCustomerId: string | null;
		stripeSubscriptionId: string | null;
		stripeSubscriptionStatus: string | null;
		inviteQuota: number;
	}> = {},
) => {
	const user = {
		id: User.UserId.make(overrides.id ?? "user_attacker"),
		email: overrides.email ?? "billing@acme.test",
		name: overrides.name ?? "Bob",
		lastName: overrides.lastName ?? "Builder",
		stripeCustomerId: overrides.stripeCustomerId ?? null,
		stripeSubscriptionId: overrides.stripeSubscriptionId ?? null,
		stripeSubscriptionStatus: overrides.stripeSubscriptionStatus ?? null,
		inviteQuota: overrides.inviteQuota ?? 1,
	};
	mocks.dbState.usersById.set(user.id, user);
	return user;
};

describe("Stripe customer ownership guards", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		mocks.dbState.otherUsers.clear();
		mocks.dbState.otherSso.clear();
		mocks.dbState.otherDevAccounts.clear();
		mocks.dbState.usersById.clear();
		mocks.dbState.concurrentStripeCustomerId = null;
		mocks.dbState.selectCount = 0;
		mocks.stripe.customers.list.mockResolvedValue({ data: [] });
		mocks.stripe.customers.create.mockResolvedValue({
			id: "cus_fresh",
			metadata: { userId: "user_attacker" },
		});
		mocks.stripe.customers.update.mockImplementation(
			async (id: string, params: { metadata?: Record<string, string> }) => ({
				id,
				metadata: params.metadata ?? {},
			}),
		);
		mocks.stripe.subscriptions.list.mockResolvedValue({ data: [] });
		mocks.stripe.billingPortal.sessions.create.mockImplementation(
			async ({ customer }: { customer: string }) => ({
				url: `https://billing.stripe.test/session/${customer}`,
			}),
		);
	});

	it("returns an existing stripeCustomerId without contacting Stripe or DB", async () => {
		const user = makeUser({ stripeCustomerId: "cus_already_linked" });

		const id = await ensureStripeCustomerId(user);

		expect(id).toBe("cus_already_linked");
		expect(mocks.stripe.customers.list).not.toHaveBeenCalled();
		expect(mocks.stripe.customers.create).not.toHaveBeenCalled();
		expect(mocks.dbState.selectCount).toBe(0);
	});

	it("orders active candidates with own userId first, then untagged, then other userIds, skipping deleted", () => {
		const candidates = orderStripeCustomerCandidates(
			[
				{ id: "cus_deleted", deleted: true } as never,
				{
					id: "cus_other",
					deleted: false,
					metadata: { userId: "user_other" },
				} as never,
				{ id: "cus_untagged", deleted: false, metadata: {} } as never,
				{
					id: "cus_self",
					deleted: false,
					metadata: { userId: "user_me" },
				} as never,
			],
			"user_me",
		);

		expect(candidates.map((c) => c.id)).toEqual([
			"cus_self",
			"cus_untagged",
			"cus_other",
		]);
	});

	it("refuses to claim a Stripe customer owned by an existing user via metadata.userId", async () => {
		makeUser({
			id: "user_victim",
			email: "alice@acme.test",
			stripeCustomerId: "cus_victim",
		});
		const user = makeUser();
		mocks.stripe.customers.list.mockResolvedValue({
			data: [
				{
					id: "cus_victim",
					deleted: false,
					metadata: { userId: "user_victim" },
				},
			],
		});

		const customerId = await ensureStripeCustomerId(user);

		expect(customerId).toBe("cus_fresh");
		expect(mocks.stripe.customers.update).not.toHaveBeenCalled();
		expect(mocks.stripe.customers.create).toHaveBeenCalledWith({
			email: "billing@acme.test",
			metadata: { userId: "user_attacker" },
		});
		expect(mocks.dbState.usersById.get(user.id)?.stripeCustomerId).toBe(
			"cus_fresh",
		);
	});

	it("refuses to claim an untagged Stripe customer already linked to another user in users", async () => {
		const user = makeUser();
		mocks.dbState.otherUsers.set("cus_victim_legacy", "user_victim");
		mocks.stripe.customers.list.mockResolvedValue({
			data: [{ id: "cus_victim_legacy", deleted: false, metadata: {} }],
		});

		const customerId = await ensureStripeCustomerId(user);

		expect(customerId).toBe("cus_fresh");
		expect(mocks.stripe.customers.update).not.toHaveBeenCalled();
		expect(mocks.stripe.customers.create).toHaveBeenCalledTimes(1);
	});

	it("refuses to claim an untagged Stripe customer already owned by another user's SSO billing", async () => {
		const user = makeUser();
		mocks.dbState.otherSso.set("cus_sso_victim", "user_victim");
		mocks.stripe.customers.list.mockResolvedValue({
			data: [{ id: "cus_sso_victim", deleted: false, metadata: {} }],
		});

		const customerId = await ensureStripeCustomerId(user);

		expect(customerId).toBe("cus_fresh");
		expect(mocks.stripe.customers.update).not.toHaveBeenCalled();
	});

	it("refuses to claim an untagged Stripe customer already owned by another user's developer account", async () => {
		const user = makeUser();
		mocks.dbState.otherDevAccounts.set("cus_dev_victim", "user_victim");
		mocks.stripe.customers.list.mockResolvedValue({
			data: [{ id: "cus_dev_victim", deleted: false, metadata: {} }],
		});

		const customerId = await ensureStripeCustomerId(user);

		expect(customerId).toBe("cus_fresh");
		expect(mocks.stripe.customers.update).not.toHaveBeenCalled();
	});

	it("still adopts a customer with no owner or a deleted userId when no other DB record owns it", async () => {
		for (const [index, metadata] of [
			[{ source: "guest" }],
			[{ userId: "gone_deleted_user" }],
		].entries()) {
			const user = makeUser({
				id: `user_adopt_${index}`,
				email: `adopt${index}@acme.test`,
			});
			mocks.stripe.customers.list.mockResolvedValue({
				data: [
					{ id: `cus_adopt_${index}`, deleted: false, metadata: metadata[0] },
				],
			});

			const customerId = await ensureStripeCustomerId(user);

			expect(customerId).toBe(`cus_adopt_${index}`);
			expect(mocks.stripe.customers.update).toHaveBeenCalledWith(
				`cus_adopt_${index}`,
				{
					metadata: { ...metadata[0], userId: user.id },
				},
			);
		}
		expect(mocks.stripe.customers.create).not.toHaveBeenCalled();
	});

	it("skips a victim customer and still claims the user's own customer when multiple share an email", async () => {
		makeUser({
			id: "user_victim",
			email: "victim@acme.test",
			stripeCustomerId: "cus_victim",
		});
		const user = makeUser({ id: "user_alice" });
		mocks.stripe.customers.list.mockResolvedValue({
			data: [
				{
					id: "cus_victim",
					deleted: false,
					metadata: { userId: "user_victim" },
				},
				{
					id: "cus_alice_existing",
					deleted: false,
					metadata: { userId: "user_alice" },
				},
			],
		});

		const customerId = await ensureStripeCustomerId(user);

		expect(customerId).toBe("cus_alice_existing");
		expect(mocks.stripe.customers.update).toHaveBeenCalledWith(
			"cus_alice_existing",
			{ metadata: { userId: "user_alice" } },
		);
		expect(mocks.stripe.customers.create).not.toHaveBeenCalled();
	});

	it("returns the winning stripeCustomerId when a concurrent request persists first", async () => {
		const user = makeUser();
		mocks.dbState.concurrentStripeCustomerId = "cus_winner";

		const customerId = await ensureUserStripeCustomer(fakeDb as never, user);

		expect(customerId).toBe("cus_winner");
		expect(mocks.dbState.usersById.get(user.id)?.stripeCustomerId).toBe(
			"cus_winner",
		);
	});

	it("does not query Stripe by email when email is blank", async () => {
		const user = makeUser({ email: "   " });

		const customerId = await ensureStripeCustomerId(user);

		expect(customerId).toBe("cus_fresh");
		expect(mocks.stripe.customers.list).not.toHaveBeenCalled();
	});

	it("provisionStripeCustomer does not steal another user's customer or Pro subscription", async () => {
		makeUser({
			id: "user_victim",
			email: "alice@acme.test",
			stripeCustomerId: "cus_victim_pro",
		});
		const user = makeUser({ id: "user_new", email: "billing@acme.test" });
		mocks.stripe.customers.list.mockResolvedValue({
			data: [
				{
					id: "cus_victim_pro",
					deleted: false,
					metadata: { userId: "user_victim" },
				},
			],
		});
		mocks.stripe.customers.create.mockResolvedValue({
			id: "cus_new_clean",
			metadata: { userId: "user_new" },
		});
		mocks.stripe.subscriptions.list.mockImplementation(
			async ({ customer }: { customer: string }) =>
				customer === "cus_victim_pro"
					? {
							data: [
								{
									id: "sub_victim_pro",
									status: "active",
									metadata: {},
									items: {
										data: [{ quantity: 5, price: { id: "price_pro" } }],
									},
								},
							],
						}
					: { data: [] },
		);

		const result = await provisionStripeCustomer(
			fakeDb as never,
			user as never,
		);

		expect(mocks.stripe.customers.update).not.toHaveBeenCalled();
		expect(mocks.stripe.customers.create).toHaveBeenCalledWith(
			{
				email: "billing@acme.test",
				name: "Bob Builder",
				metadata: { userId: "user_new" },
			},
			{ idempotencyKey: "cap-signup-user_new" },
		);
		expect(result.stripeCustomerId).toBe("cus_new_clean");
		expect(result.stripeSubscriptionId).toBeNull();
		expect(result.inviteQuota).toBe(1);
	});

	it("provisionStripeCustomer still links an unowned customer and syncs its Pro subscription", async () => {
		const user = makeUser({ id: "user_buyer", email: "buyer@acme.test" });
		mocks.stripe.customers.list.mockResolvedValue({
			data: [{ id: "cus_unowned_pro", deleted: false, metadata: {} }],
		});
		mocks.stripe.subscriptions.list.mockResolvedValue({
			data: [
				{
					id: "sub_pro_1",
					status: "active",
					metadata: {},
					items: { data: [{ quantity: 3, price: { id: "price_pro" } }] },
				},
			],
		});

		const result = await provisionStripeCustomer(
			fakeDb as never,
			user as never,
		);

		expect(result.stripeCustomerId).toBe("cus_unowned_pro");
		expect(result.stripeSubscriptionId).toBe("sub_pro_1");
		expect(result.stripeSubscriptionStatus).toBe("active");
		expect(result.inviteQuota).toBe(3);
	});

	it("provisionStripeCustomer leaves stripeCustomerId unset if subscriptions.list fails so a retry still recovers Pro", async () => {
		const user = makeUser({ id: "user_retry", email: "retry@acme.test" });
		let stripeMetadata: Record<string, string> = {};
		mocks.stripe.customers.list.mockImplementation(async () => ({
			data: [
				{
					id: "cus_retry_pro",
					deleted: false,
					metadata: { ...stripeMetadata },
				},
			],
		}));
		mocks.stripe.customers.update.mockImplementation(
			async (id: string, params: { metadata?: Record<string, string> }) => {
				stripeMetadata = { ...(params.metadata ?? {}) };
				return { id, metadata: { ...stripeMetadata } };
			},
		);
		mocks.stripe.subscriptions.list
			.mockRejectedValueOnce(new Error("Stripe 503"))
			.mockResolvedValueOnce({
				data: [
					{
						id: "sub_pro_retry",
						status: "active",
						metadata: {},
						items: { data: [{ quantity: 4, price: { id: "price_pro" } }] },
					},
				],
			});

		await expect(
			provisionStripeCustomer(fakeDb as never, user as never),
		).rejects.toThrow("Stripe 503");

		expect(mocks.dbState.usersById.get(user.id)?.stripeCustomerId).toBeNull();
		expect(
			mocks.dbState.usersById.get(user.id)?.stripeSubscriptionId,
		).toBeNull();

		const recovered = await provisionStripeCustomer(
			fakeDb as never,
			user as never,
		);
		expect(recovered.stripeCustomerId).toBe("cus_retry_pro");
		expect(recovered.stripeSubscriptionId).toBe("sub_pro_retry");
		expect(recovered.stripeSubscriptionStatus).toBe("active");
		expect(recovered.inviteQuota).toBe(4);
		expect(mocks.stripe.customers.create).not.toHaveBeenCalled();
	});

	it("manageBilling action, POST /api/settings/billing/manage, and ensureDeveloperStripeCustomer refuse another user's customer", async () => {
		makeUser({
			id: "user_victim",
			email: "alice@acme.test",
			stripeCustomerId: "cus_victim",
		});
		const user = makeUser();
		mocks.getCurrentUser.mockResolvedValue(user);
		mocks.stripe.customers.list.mockResolvedValue({
			data: [
				{
					id: "cus_victim",
					deleted: false,
					metadata: { userId: "user_victim" },
				},
			],
		});

		const actionUrl = await manageBilling();
		expect(actionUrl).toBe("https://billing.stripe.test/session/cus_fresh");
		expect(mocks.stripe.billingPortal.sessions.create).toHaveBeenCalledWith({
			customer: "cus_fresh",
			return_url: "https://cap.test/dashboard/settings/organization/billing",
		});

		user.stripeCustomerId = null;
		const storedUser = mocks.dbState.usersById.get(user.id);
		if (storedUser) storedUser.stripeCustomerId = null;
		const routeResponse = await manageBillingRoute(
			new NextRequest("https://cap.test/api/settings/billing/manage", {
				method: "POST",
			}),
		);
		expect(routeResponse.status).toBe(200);
		expect(await routeResponse.json()).toBe(
			"https://billing.stripe.test/session/cus_fresh",
		);

		user.stripeCustomerId = null;
		if (storedUser) storedUser.stripeCustomerId = null;
		const devCustomerId = await ensureDeveloperStripeCustomer({
			user,
			account: { id: "dev_acct_1", stripeCustomerId: null },
		});
		expect(devCustomerId).toBe("cus_fresh");
		expect(mocks.stripe.customers.update).not.toHaveBeenCalled();
	});
});
