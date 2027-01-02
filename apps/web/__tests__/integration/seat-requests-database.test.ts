import { randomUUID } from "node:crypto";
import * as Db from "@cap/database/schema";
import { Organisation, User } from "@cap/web-domain";
import { and, eq } from "drizzle-orm";
import { drizzle, type MySql2Database } from "drizzle-orm/mysql2";
import { createPool, type Pool } from "mysql2/promise";
import {
	afterAll,
	beforeAll,
	beforeEach,
	describe,
	expect,
	it,
	vi,
} from "vitest";

const fixture = vi.hoisted(() => ({
	database: undefined as unknown,
	currentUserId: null as string | null,
	rateLimited: false,
	sent: [] as { email: string; subject: string; othersWaiting: string[] }[],
	events: [] as { event: string; properties?: Record<string, unknown> }[],
	stripeQuantity: new Map<string, number>(),
	stripeFails: false,
	paymentPending: false,
	purchases: [] as { organizationId: string; quantity: number }[],
	purchaseGate: null as null | { started: () => void; release: Promise<void> },
	env: {
		CAP_SEAT_REQUESTS: true,
		WEB_URL: "https://cap.example",
	},
}));

vi.mock("server-only", () => ({}));
vi.mock("@cap/database", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/database")>()),
	db: () => {
		if (!fixture.database) throw new Error("Test database is not connected.");
		return fixture.database;
	},
}));
vi.mock("@cap/env", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/env")>()),
	serverEnv: () => fixture.env,
	buildEnv: { NEXT_PUBLIC_IS_CAP: "true" },
}));
vi.mock("@cap/database/auth/session", async () => {
	const Db = await import("@cap/database/schema");
	const { eq } = await import("drizzle-orm");
	return {
		getCurrentUser: async () => {
			if (!fixture.currentUserId) return null;
			const [user] = await (fixture.database as MySql2Database)
				.select()
				.from(Db.users)
				.where(eq(Db.users.id, fixture.currentUserId as never));
			return user ?? null;
		},
	};
});
vi.mock("@cap/database/emails/config", () => ({
	sendEmail: async (input: {
		email: string;
		subject: string;
		react: { props: { othersWaiting?: string[] } };
	}) => {
		fixture.sent.push({
			email: input.email,
			subject: input.subject,
			othersWaiting: input.react.props.othersWaiting ?? [],
		});
		return {};
	},
}));
vi.mock("@cap/database/emails/seat-request", () => ({
	SeatRequest: (props: Record<string, unknown>) => ({ props }),
}));
vi.mock("@cap/utils", async (importOriginal) => ({
	...(await importOriginal<typeof import("@cap/utils")>()),
	isProSubscription: () => true,
	stripe: () => ({
		subscriptions: {
			retrieve: async (subscriptionId: string) => {
				if (fixture.stripeFails) throw new Error("Stripe is down");
				return {
					customer: `cus_${subscriptionId}`,
					items: {
						data: [
							{ quantity: fixture.stripeQuantity.get(subscriptionId) ?? 1 },
						],
					},
				};
			},
		},
	}),
}));
vi.mock("@/actions/organization/update-seat-quantity", async () => {
	const Db = await import("@cap/database/schema");
	const { eq } = await import("drizzle-orm");
	return {
		updateSeatQuantity: async (organizationId: string, quantity: number) => {
			if (fixture.paymentPending) {
				return {
					success: false,
					message: "Payment is pending.",
					paymentUrl: "https://invoice.stripe.com/i/example",
				};
			}
			if (fixture.purchaseGate) {
				fixture.purchaseGate.started();
				await fixture.purchaseGate.release;
			}
			const database = fixture.database as MySql2Database;
			const [organization] = await database
				.select({ ownerId: Db.organizations.ownerId })
				.from(Db.organizations)
				.where(eq(Db.organizations.id, organizationId as never));
			const [owner] = await database
				.select({ subscriptionId: Db.users.stripeSubscriptionId })
				.from(Db.users)
				.where(eq(Db.users.id, organization?.ownerId as never));
			fixture.purchases.push({ organizationId, quantity });
			fixture.stripeQuantity.set(owner?.subscriptionId ?? "", quantity);
			await database
				.update(Db.users)
				.set({ inviteQuota: quantity })
				.where(eq(Db.users.id, organization?.ownerId as never));
			return { success: true, newQuantity: quantity };
		},
	};
});
vi.mock("@/lib/rate-limit", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/rate-limit")>()),
	isRateLimited: async () => fixture.rateLimited,
}));
vi.mock("@/lib/server-analytics", () => ({
	trackServerEvent: (
		_userId: string,
		event: string,
		properties?: Record<string, unknown>,
	) => {
		fixture.events.push({ event, properties });
	},
}));
vi.mock("next/cache", () => ({ revalidatePath: () => {} }));

const {
	approveSeatRequest,
	declineSeatRequest,
	getSeatRequestOffer,
	getSeatRequests,
	requestProSeat,
} = await import("@/actions/organization/seat-requests");

const databaseUrl = process.env.CAP_INFRA_TEST_DATABASE_URL;
const id = () => randomUUID().replaceAll("-", "").slice(0, 15);
const database = () => fixture.database as MySql2Database;
let testPool: Pool | undefined;
const pool = () => {
	if (!testPool) throw new Error("Test database is not connected.");
	return testPool;
};
const as = (userId: User.UserId | null) => {
	fixture.currentUserId = userId;
};

const createUser = async (name: string, subscription?: { quota: number }) => {
	const userId = User.UserId.make(id());
	const subscriptionId = subscription ? `sub_${userId}` : null;
	await database()
		.insert(Db.users)
		.values({
			id: userId,
			email: `${name.toLowerCase()}-${userId}@example.com`,
			name,
			activeOrganizationId: Organisation.OrganisationId.make(""),
			stripeSubscriptionId: subscriptionId,
			stripeSubscriptionStatus: subscription ? "active" : null,
			stripeCustomerId: subscriptionId ? `cus_${subscriptionId}` : null,
			inviteQuota: subscription?.quota ?? 1,
		});
	if (subscriptionId && subscription)
		fixture.stripeQuantity.set(subscriptionId, subscription.quota);
	return userId;
};

const addMember = async (
	organizationId: Organisation.OrganisationId,
	userId: User.UserId,
	role: "owner" | "admin" | "member",
	hasProSeat = false,
) => {
	await database().insert(Db.organizationMembers).values({
		id: id(),
		organizationId,
		userId,
		role,
		hasProSeat,
	});
};

const workspace = async (
	options: { quota?: number; paying?: boolean } = {},
) => {
	const owner = await createUser(
		"Owner",
		options.paying === false ? undefined : { quota: options.quota ?? 2 },
	);
	const organizationId = Organisation.OrganisationId.make(id());
	await database().insert(Db.organizations).values({
		id: organizationId,
		name: "Example Co",
		ownerId: owner,
	});
	await addMember(organizationId, owner, "owner");
	const admin = await createUser("Avery");
	await addMember(organizationId, admin, "admin");
	const member = await createUser("Dana");
	await addMember(organizationId, member, "member");
	await database()
		.update(Db.users)
		.set({ activeOrganizationId: organizationId })
		.where(eq(Db.users.id, member));
	return { owner, admin, member, organizationId };
};

const requestRows = (organizationId: Organisation.OrganisationId) =>
	database()
		.select()
		.from(Db.organizationSeatRequests)
		.where(eq(Db.organizationSeatRequests.organizationId, organizationId));

const seat = async (
	organizationId: Organisation.OrganisationId,
	userId: User.UserId,
) => {
	const [row] = await database()
		.select({ hasProSeat: Db.organizationMembers.hasProSeat })
		.from(Db.organizationMembers)
		.where(
			and(
				eq(Db.organizationMembers.organizationId, organizationId),
				eq(Db.organizationMembers.userId, userId),
			),
		);
	const [user] = await database()
		.select({
			thirdParty: Db.users.thirdPartyStripeSubscriptionId,
		})
		.from(Db.users)
		.where(eq(Db.users.id, userId));
	return { hasProSeat: row?.hasProSeat ?? null, thirdParty: user?.thirdParty };
};

const waitForLockWait = async () => {
	for (let attempt = 0; attempt < 2000; attempt++) {
		const [rows] = (await pool().query(
			"SELECT COUNT(*) AS waiting FROM performance_schema.data_lock_waits",
		)) as unknown as [{ waiting: number }[]];
		if (Number(rows[0]?.waiting) > 0) return;
	}
	throw new Error("The second approval never waited on the first.");
};

const requestFor = async (
	organizationId: Organisation.OrganisationId,
	userId: User.UserId,
) => {
	as(userId);
	expect(await requestProSeat(organizationId)).toEqual({
		ok: true,
		status: "requested",
	});
	const [row] = await database()
		.select()
		.from(Db.organizationSeatRequests)
		.where(
			and(
				eq(Db.organizationSeatRequests.organizationId, organizationId),
				eq(Db.organizationSeatRequests.userId, userId),
			),
		);
	if (!row) throw new Error("Missing request");
	return row;
};

describe.runIf(Boolean(databaseUrl))(
	"seat requests against a real database",
	() => {
		beforeAll(async () => {
			if (!databaseUrl) throw new Error("Missing isolated test database URL.");
			const url = new URL(databaseUrl);
			if (
				url.protocol !== "mysql:" ||
				!["127.0.0.1", "localhost", "[::1]"].includes(url.hostname) ||
				!/^\/cap_infra_[a-z0-9_]+$/.test(url.pathname)
			)
				throw new Error("These tests require a session-scoped local database.");
			testPool = createPool({ uri: databaseUrl, connectionLimit: 6 });
			fixture.database = drizzle(testPool);
		});

		beforeEach(() => {
			fixture.rateLimited = false;
			fixture.stripeFails = false;
			fixture.paymentPending = false;
			fixture.sent = [];
			fixture.events = [];
			fixture.purchases = [];
			fixture.purchaseGate = null;
			fixture.currentUserId = null;
			fixture.env.CAP_SEAT_REQUESTS = true;
		});

		afterAll(async () => {
			await testPool?.end();
		});

		it("offers a seat only to free members of a paying workspace", async () => {
			const { owner, admin, member, organizationId } = await workspace();
			as(member);
			expect(await getSeatRequestOffer()).toEqual({
				organizationId,
				organizationName: "Example Co",
				requested: false,
			});
			as(owner);
			expect(await getSeatRequestOffer(organizationId)).toBeNull();
			as(admin);
			expect(await getSeatRequestOffer(organizationId)).toBeNull();

			const outsider = await createUser("Kim");
			as(outsider);
			expect(await getSeatRequestOffer(organizationId)).toBeNull();
			expect(await requestProSeat(organizationId)).toEqual({
				ok: false,
				reason: "unavailable",
			});

			const unpaid = await workspace({ paying: false });
			as(unpaid.member);
			expect(await getSeatRequestOffer(unpaid.organizationId)).toBeNull();
			expect(await requestProSeat(unpaid.organizationId)).toEqual({
				ok: false,
				reason: "unavailable",
			});

			fixture.env.CAP_SEAT_REQUESTS = false;
			as(member);
			expect(await getSeatRequestOffer(organizationId)).toBeNull();
			expect(await requestProSeat(organizationId)).toEqual({
				ok: false,
				reason: "unavailable",
			});
			expect(await requestRows(organizationId)).toEqual([]);
		});

		it("keeps one request per member and batches admin emails", async () => {
			const { organizationId, member } = await workspace({ quota: 5 });
			await requestFor(organizationId, member);
			expect(fixture.sent.map((email) => email.subject)).toEqual([
				"Dana asked for a Cap Pro seat in Example Co",
				"Dana asked for a Cap Pro seat in Example Co",
			]);
			as(member);
			expect(await getSeatRequestOffer(organizationId)).toMatchObject({
				requested: true,
			});

			fixture.sent = [];
			await requestFor(organizationId, member);
			expect(await requestRows(organizationId)).toHaveLength(1);
			expect(fixture.sent).toEqual([]);

			const second = await createUser("Sam");
			await addMember(organizationId, second, "member");
			await requestFor(organizationId, second);
			expect(fixture.sent).toEqual([]);
			expect(
				fixture.events.filter(
					(entry) => entry.event === "seat_request_created",
				),
			).toHaveLength(2);

			await database()
				.update(Db.organizationSeatRequests)
				.set({ notifiedAt: new Date(Date.now() - 11 * 60 * 1000) })
				.where(eq(Db.organizationSeatRequests.organizationId, organizationId));
			const third = await createUser("Lee");
			await addMember(organizationId, third, "member");
			await requestFor(organizationId, third);
			expect(fixture.sent).toHaveLength(2);
			expect([...(fixture.sent[0]?.othersWaiting ?? [])].sort()).toEqual([
				"Dana",
				"Sam",
			]);

			as(member);
			fixture.rateLimited = true;
			const fourth = await createUser("Rio");
			await addMember(organizationId, fourth, "member");
			as(fourth);
			expect(await requestProSeat(organizationId)).toEqual({
				ok: false,
				reason: "rate_limited",
			});
		});

		it("assigns a spare seat once, however many times approve is clicked", async () => {
			const { owner, admin, member, organizationId } = await workspace({
				quota: 2,
			});
			const request = await requestFor(organizationId, member);

			as(owner);
			const first = approveSeatRequest({ requestId: request.id });
			as(admin);
			const second = approveSeatRequest({ requestId: request.id });
			const results = await Promise.all([first, second]);
			expect(results).toEqual([
				{ ok: true, status: "approved", seatAdded: false },
				{ ok: true, status: "approved", seatAdded: false },
			]);
			expect(await seat(organizationId, member)).toEqual({
				hasProSeat: true,
				thirdParty: `sub_${owner}`,
			});
			expect(
				fixture.events.filter(
					(entry) => entry.event === "seat_request_approved",
				),
			).toHaveLength(1);
			expect(fixture.purchases).toEqual([]);

			as(member);
			expect(await getSeatRequestOffer(organizationId)).toBeNull();
		});

		it("uses a spare seat instead of buying one when the owner confirms a purchase", async () => {
			const { owner, member, organizationId } = await workspace({ quota: 2 });
			const request = await requestFor(organizationId, member);

			as(owner);
			expect(
				await approveSeatRequest({ requestId: request.id, seatQuantity: 3 }),
			).toEqual({ ok: true, status: "approved", seatAdded: false });
			expect(await seat(organizationId, member)).toEqual({
				hasProSeat: true,
				thirdParty: `sub_${owner}`,
			});
			expect(fixture.purchases).toEqual([]);
		});

		it("gives the last spare seat to one of two requests approved at once", async () => {
			const { owner, admin, member, organizationId } = await workspace({
				quota: 2,
			});
			const other = await createUser("Sam");
			await addMember(organizationId, other, "member");
			const first = await requestFor(organizationId, member);
			const second = await requestFor(organizationId, other);

			as(owner);
			const a = approveSeatRequest({ requestId: first.id });
			as(admin);
			const b = approveSeatRequest({ requestId: second.id });
			const results = await Promise.all([a, b]);
			expect(results).toContainEqual({
				ok: true,
				status: "approved",
				seatAdded: false,
			});
			expect(results).toContainEqual({ ok: false, reason: "needs_seat" });
			const seats = await Promise.all([
				seat(organizationId, member),
				seat(organizationId, other),
			]);
			expect(seats.filter((entry) => entry.hasProSeat)).toHaveLength(1);
		});

		it("buys exactly one seat when the owner confirms twice at the same time", async () => {
			const { owner, member, organizationId } = await workspace({ quota: 1 });
			const request = await requestFor(organizationId, member);

			as(owner);
			expect(await getSeatRequests(organizationId)).toMatchObject({
				available: true,
				spareSeats: 0,
				canAddSeats: true,
				seatQuantity: 1,
				requests: [{ id: request.id, name: "Dana" }],
			});
			expect(await approveSeatRequest({ requestId: request.id })).toEqual({
				ok: false,
				reason: "needs_seat",
			});
			expect(
				await approveSeatRequest({ requestId: request.id, seatQuantity: 3 }),
			).toEqual({ ok: false, reason: "quantity_changed" });
			expect(fixture.purchases).toEqual([]);

			let started = () => {};
			let release = () => {};
			const purchaseStarted = new Promise<void>((resolve) => {
				started = resolve;
			});
			fixture.purchaseGate = {
				started,
				release: new Promise<void>((resolve) => {
					release = resolve;
				}),
			};
			const pending = Promise.all([
				approveSeatRequest({ requestId: request.id, seatQuantity: 2 }),
				approveSeatRequest({ requestId: request.id, seatQuantity: 2 }),
			]);
			await purchaseStarted;
			await waitForLockWait();
			release();
			const results = await pending;
			expect(results).toContainEqual({
				ok: true,
				status: "approved",
				seatAdded: true,
			});
			expect(fixture.purchases).toEqual([{ organizationId, quantity: 2 }]);
			expect(await seat(organizationId, member)).toMatchObject({
				hasProSeat: true,
			});
			expect(
				fixture.events.filter(
					(entry) => entry.event === "seat_request_seat_added",
				),
			).toHaveLength(1);
			expect(await getSeatRequests(organizationId)).toMatchObject({
				requests: [],
			});
		});

		it("keeps the request open and the seat unassigned while payment is pending", async () => {
			const { owner, member, organizationId } = await workspace({ quota: 1 });
			const request = await requestFor(organizationId, member);
			as(owner);
			fixture.paymentPending = true;
			expect(
				await approveSeatRequest({ requestId: request.id, seatQuantity: 2 }),
			).toEqual({
				ok: false,
				reason: "billing",
				message: "Payment is pending.",
				paymentUrl: "https://invoice.stripe.com/i/example",
			});
			expect(await seat(organizationId, member)).toMatchObject({
				hasProSeat: false,
				thirdParty: null,
			});
			const [row] = await requestRows(organizationId);
			expect(row?.status).toBe("pending");
			expect(fixture.events.map(({ event }) => event)).not.toContain(
				"seat_request_seat_added",
			);
		});

		it("leaves everything unchanged when billing fails or an admin can't buy", async () => {
			const { owner, admin, member, organizationId } = await workspace({
				quota: 1,
			});
			const request = await requestFor(organizationId, member);

			as(admin);
			expect(await getSeatRequests(organizationId)).toMatchObject({
				canAddSeats: false,
				spareSeats: 0,
			});
			expect(
				await approveSeatRequest({ requestId: request.id, seatQuantity: 2 }),
			).toEqual({ ok: false, reason: "needs_seat" });

			as(owner);
			fixture.stripeFails = true;
			expect(
				await approveSeatRequest({ requestId: request.id, seatQuantity: 2 }),
			).toMatchObject({ ok: false, reason: "billing" });
			expect(fixture.purchases).toEqual([]);
			expect(await seat(organizationId, member)).toMatchObject({
				hasProSeat: false,
			});
			const [row] = await requestRows(organizationId);
			expect(row?.status).toBe("pending");
		});

		it("declines quietly and lets the member ask again later", async () => {
			const { owner, member, organizationId } = await workspace();
			const request = await requestFor(organizationId, member);
			as(owner);
			expect(await declineSeatRequest(request.id)).toEqual({ ok: true });
			expect(await getSeatRequests(organizationId)).toMatchObject({
				requests: [],
			});
			expect(await approveSeatRequest({ requestId: request.id })).toEqual({
				ok: true,
				status: "declined",
				seatAdded: false,
			});

			as(member);
			expect(await getSeatRequestOffer(organizationId)).toMatchObject({
				requested: true,
			});
			fixture.sent = [];
			expect(await requestProSeat(organizationId)).toEqual({
				ok: true,
				status: "requested",
			});
			expect(fixture.sent).toEqual([]);

			await database()
				.update(Db.organizationSeatRequests)
				.set({ decidedAt: new Date(Date.now() - 15 * 24 * 60 * 60 * 1000) })
				.where(eq(Db.organizationSeatRequests.id, request.id));
			expect(await getSeatRequestOffer(organizationId)).toMatchObject({
				requested: false,
			});
			await requestFor(organizationId, member);
			const [row] = await requestRows(organizationId);
			expect(row).toMatchObject({ id: request.id, status: "pending" });
		});

		it("drops requests from members who left or already got a seat", async () => {
			const { owner, member, organizationId } = await workspace({ quota: 3 });
			const other = await createUser("Sam");
			await addMember(organizationId, other, "member");
			const leaving = await requestFor(organizationId, member);
			await requestFor(organizationId, other);

			await database()
				.update(Db.organizationMembers)
				.set({ hasProSeat: true })
				.where(
					and(
						eq(Db.organizationMembers.organizationId, organizationId),
						eq(Db.organizationMembers.userId, other),
					),
				);
			await database()
				.delete(Db.organizationMembers)
				.where(
					and(
						eq(Db.organizationMembers.organizationId, organizationId),
						eq(Db.organizationMembers.userId, member),
					),
				);

			as(owner);
			expect(await getSeatRequests(organizationId)).toMatchObject({
				requests: [],
			});
			expect(await approveSeatRequest({ requestId: leaving.id })).toEqual({
				ok: true,
				status: "cancelled",
				seatAdded: false,
			});
			expect(fixture.purchases).toEqual([]);
		});

		it("refuses people who don't manage seats", async () => {
			const { member, organizationId } = await workspace();
			const request = await requestFor(organizationId, member);
			const other = await createUser("Sam");
			await addMember(organizationId, other, "member");
			as(other);
			await expect(getSeatRequests(organizationId)).rejects.toThrow();
			await expect(
				approveSeatRequest({ requestId: request.id }),
			).rejects.toThrow();
			await expect(declineSeatRequest(request.id)).rejects.toThrow();
			const outsider = await createUser("Kim");
			as(outsider);
			await expect(
				approveSeatRequest({ requestId: request.id }),
			).rejects.toThrow();
			expect(await seat(organizationId, member)).toMatchObject({
				hasProSeat: false,
			});
		});
	},
);
