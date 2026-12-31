"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { sendEmail } from "@cap/database/emails/config";
import { SeatRequest } from "@cap/database/emails/seat-request";
import { greetingFirstName, nanoId } from "@cap/database/helpers";
import {
	organizationMembers,
	organizationSeatRequests,
	organizations,
	users,
} from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { isProSubscription, stripe, userIsPro } from "@cap/utils";
import type { Organisation, User } from "@cap/web-domain";
import { and, asc, eq, gt, inArray } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import {
	pendingSeatRequestCutoff,
	SEAT_REQUEST_EMAIL_WINDOW_MS,
	type SeatRequestOffer,
	seatRequestIsOpen,
} from "@/lib/seat-request-state";
import { loadSeatRequestOffer, seatRequestsEnabled } from "@/lib/seat-requests";
import { trackServerEvent } from "@/lib/server-analytics";
import {
	calculateProSeats,
	hasActiveDirectSubscription,
	selectProSeatProvider,
} from "@/utils/organization";
import { requireOrganizationProSeatManager } from "./authorization";
import { updateSeatQuantity } from "./update-seat-quantity";

type Transaction = Parameters<
	Parameters<ReturnType<typeof db>["transaction"]>[0]
>[0];

const MAX_SEATS = 500;

const affectedRows = (result: unknown) => {
	const header = Array.isArray(result) ? result[0] : result;
	return (header as { affectedRows?: number } | undefined)?.affectedRows ?? 0;
};

async function requireUser() {
	const user = await getCurrentUser();
	if (!user) throw new Error("Unauthorized");
	return user;
}

async function lockOrganization(
	tx: Transaction,
	organizationId: Organisation.OrganisationId,
) {
	const [organization] = await tx
		.select({
			name: organizations.name,
			ownerId: organizations.ownerId,
			tombstoneAt: organizations.tombstoneAt,
		})
		.from(organizations)
		.where(eq(organizations.id, organizationId))
		.for("update")
		.limit(1);
	return organization && !organization.tombstoneAt ? organization : null;
}

export async function getSeatRequestOffer(
	organizationId?: string,
): Promise<SeatRequestOffer | null> {
	const user = await getCurrentUser();
	if (!user || !seatRequestsEnabled()) return null;
	const target =
		typeof organizationId === "string" && organizationId
			? organizationId
			: user.activeOrganizationId;
	if (!target) return null;
	return loadSeatRequestOffer(user, target as Organisation.OrganisationId);
}

export type RequestProSeatResult =
	| { ok: true; status: "requested" }
	| { ok: false; reason: "unavailable" | "rate_limited" | "already_pro" };

export async function requestProSeat(
	organizationId: string,
): Promise<RequestProSeatResult> {
	const user = await requireUser();
	if (!seatRequestsEnabled() || typeof organizationId !== "string")
		return { ok: false, reason: "unavailable" };
	if (userIsPro(user)) return { ok: false, reason: "already_pro" };

	const orgId = organizationId as Organisation.OrganisationId;
	const offer = await loadSeatRequestOffer(user, orgId);
	if (!offer) return { ok: false, reason: "unavailable" };
	if (offer.requested) return { ok: true, status: "requested" };

	if (
		await isRateLimited(RATE_LIMIT_IDS.SEAT_REQUEST, {
			key: `seat-request:user:${user.id}`,
		})
	)
		return { ok: false, reason: "rate_limited" };

	const outcome = await db().transaction(async (tx) => {
		const organization = await lockOrganization(tx, orgId);
		if (!organization) return null;

		const [member] = await tx
			.select({
				role: organizationMembers.role,
				hasProSeat: organizationMembers.hasProSeat,
			})
			.from(organizationMembers)
			.where(
				and(
					eq(organizationMembers.organizationId, orgId),
					eq(organizationMembers.userId, user.id),
				),
			)
			.limit(1);
		if (!member || member.role !== "member" || member.hasProSeat) return null;

		const now = new Date();
		const [existing] = await tx
			.select({
				id: organizationSeatRequests.id,
				status: organizationSeatRequests.status,
				requestedAt: organizationSeatRequests.requestedAt,
				decidedAt: organizationSeatRequests.decidedAt,
			})
			.from(organizationSeatRequests)
			.where(
				and(
					eq(organizationSeatRequests.organizationId, orgId),
					eq(organizationSeatRequests.userId, user.id),
				),
			)
			.for("update")
			.limit(1);
		if (existing && seatRequestIsOpen(existing, now))
			return { created: false as const };

		const [recentlyNotified] = await tx
			.select({ id: organizationSeatRequests.id })
			.from(organizationSeatRequests)
			.where(
				and(
					eq(organizationSeatRequests.organizationId, orgId),
					gt(
						organizationSeatRequests.notifiedAt,
						new Date(now.getTime() - SEAT_REQUEST_EMAIL_WINDOW_MS),
					),
				),
			)
			.limit(1);
		const notifiedAt = recentlyNotified ? null : now;

		const requestId = existing?.id ?? nanoId();
		const values = {
			status: "pending" as const,
			requestedAt: now,
			notifiedAt,
			decidedByUserId: null,
			decidedAt: null,
			seatAdded: false,
		};
		if (existing) {
			await tx
				.update(organizationSeatRequests)
				.set(values)
				.where(eq(organizationSeatRequests.id, requestId));
		} else {
			await tx.insert(organizationSeatRequests).values({
				id: requestId,
				organizationId: orgId,
				userId: user.id,
				...values,
			});
		}
		return {
			created: true as const,
			requestId,
			notifiedAt,
			organizationName: organization.name,
		};
	});

	if (!outcome) return { ok: false, reason: "unavailable" };
	if (outcome.created) {
		trackServerEvent(user.id, "seat_request_created", {
			organization_id: orgId,
			admins_emailed: outcome.notifiedAt !== null,
		});
		if (outcome.notifiedAt) {
			await emailAdmins({
				organizationId: orgId,
				organizationName: outcome.organizationName,
				requestId: outcome.requestId,
				notifiedAt: outcome.notifiedAt,
				requester: { id: user.id, name: user.name, email: user.email },
			}).catch((error) => {
				console.error("[seat-requests] Could not email admins", {
					error: error instanceof Error ? error.message : String(error),
				});
			});
		}
	}
	return { ok: true, status: "requested" };
}

async function emailAdmins({
	organizationId,
	organizationName,
	requestId,
	notifiedAt,
	requester,
}: {
	organizationId: Organisation.OrganisationId;
	organizationName: string;
	requestId: string;
	notifiedAt: Date;
	requester: { id: User.UserId; name: string | null; email: string };
}) {
	const [admins, waiting] = await Promise.all([
		db()
			.select({ email: users.email, name: users.name })
			.from(organizationMembers)
			.innerJoin(users, eq(users.id, organizationMembers.userId))
			.where(
				and(
					eq(organizationMembers.organizationId, organizationId),
					inArray(organizationMembers.role, ["owner", "admin"]),
				),
			)
			.limit(20),
		pendingSeatRequests(organizationId, 4),
	]);
	const othersWaiting = waiting
		.filter((request) => request.userId !== requester.id)
		.slice(0, 3)
		.map((request) => request.name || request.email);
	const url = `${serverEnv().WEB_URL}/dashboard/seat-requests?organizationId=${encodeURIComponent(organizationId)}`;
	await Promise.allSettled(
		admins.map((admin) =>
			sendEmail({
				email: admin.email,
				subject: `${requester.name || requester.email} asked for a Cap Pro seat in ${organizationName}`,
				fromOverride: "Richie from Cap <richie@send.cap.so>",
				idempotencyKey: `seat-request/${requestId}/${notifiedAt.getTime()}/${admin.email}`,
				react: SeatRequest({
					email: admin.email,
					url,
					adminFirstName: greetingFirstName(admin.name),
					organizationName,
					requesterName: requester.name ?? "",
					requesterEmail: requester.email,
					othersWaiting,
				}),
			}),
		),
	);
}

function pendingSeatRequests(
	organizationId: Organisation.OrganisationId,
	limit: number,
) {
	return db()
		.select({
			id: organizationSeatRequests.id,
			userId: organizationSeatRequests.userId,
			name: users.name,
			email: users.email,
			requestedAt: organizationSeatRequests.requestedAt,
		})
		.from(organizationSeatRequests)
		.innerJoin(
			organizationMembers,
			and(
				eq(
					organizationMembers.organizationId,
					organizationSeatRequests.organizationId,
				),
				eq(organizationMembers.userId, organizationSeatRequests.userId),
				eq(organizationMembers.hasProSeat, false),
			),
		)
		.innerJoin(users, eq(users.id, organizationSeatRequests.userId))
		.where(
			and(
				eq(organizationSeatRequests.organizationId, organizationId),
				eq(organizationSeatRequests.status, "pending"),
				gt(
					organizationSeatRequests.requestedAt,
					pendingSeatRequestCutoff(new Date()),
				),
			),
		)
		.orderBy(asc(organizationSeatRequests.requestedAt))
		.limit(limit);
}

type SeatPool = {
	spareSeats: number;
	provider: { stripeSubscriptionId?: string | null } | null;
	owner:
		| {
				id: User.UserId;
				inviteQuota: number;
				stripeCustomerId: string | null;
				stripeSubscriptionId: string | null;
				stripeSubscriptionStatus: string | null;
		  }
		| undefined;
};

async function loadSeatPool(
	tx: Transaction | ReturnType<typeof db>,
	organizationId: Organisation.OrganisationId,
	ownerId: User.UserId,
	actorId: User.UserId,
	lock: boolean,
): Promise<SeatPool> {
	const membersQuery = tx
		.select({
			id: organizationMembers.id,
			userId: organizationMembers.userId,
			hasProSeat: organizationMembers.hasProSeat,
		})
		.from(organizationMembers)
		.where(eq(organizationMembers.organizationId, organizationId));
	const managersQuery = tx
		.select({
			id: users.id,
			inviteQuota: users.inviteQuota,
			stripeCustomerId: users.stripeCustomerId,
			stripeSubscriptionId: users.stripeSubscriptionId,
			stripeSubscriptionStatus: users.stripeSubscriptionStatus,
		})
		.from(users)
		.where(inArray(users.id, Array.from(new Set([ownerId, actorId]))));
	const members = lock ? await membersQuery.for("update") : await membersQuery;
	const managers = lock
		? await managersQuery.for("update")
		: await managersQuery;
	const owner = managers.find((manager) => manager.id === ownerId);
	const actor = managers.find((manager) => manager.id === actorId);
	const provider = selectProSeatProvider({
		actor,
		owner,
		actorCanManageProSeats: true,
	});
	const spareSeats = provider
		? calculateProSeats({
				inviteQuota: provider.inviteQuota ?? 1,
				ownerId,
				ownerIsPro: hasActiveDirectSubscription(owner),
				members,
			}).proSeatsRemaining
		: 0;
	return { spareSeats, provider, owner };
}

const canBuySeats = (
	role: string,
	owner: SeatPool["owner"],
): owner is NonNullable<SeatPool["owner"]> =>
	role === "owner" &&
	!!owner?.stripeCustomerId &&
	hasActiveDirectSubscription(owner);

export type SeatRequestsSettings =
	| { available: false }
	| {
			available: true;
			spareSeats: number;
			canAddSeats: boolean;
			seatQuantity: number;
			requests: {
				id: string;
				name: string | null;
				email: string;
				requestedAt: Date;
			}[];
	  };

export async function getSeatRequests(
	organizationId: string,
): Promise<SeatRequestsSettings> {
	const user = await requireUser();
	if (!seatRequestsEnabled() || typeof organizationId !== "string")
		return { available: false };
	const orgId = organizationId as Organisation.OrganisationId;
	const access = await requireOrganizationProSeatManager(user.id, orgId);

	const requests = await pendingSeatRequests(orgId, 50);
	if (requests.length === 0)
		return {
			available: true,
			spareSeats: 0,
			canAddSeats: false,
			seatQuantity: 0,
			requests: [],
		};
	const pool = await loadSeatPool(db(), orgId, access.ownerId, user.id, false);
	return {
		available: true,
		spareSeats: pool.spareSeats,
		canAddSeats: canBuySeats(access.role, pool.owner),
		seatQuantity: pool.owner?.inviteQuota ?? 1,
		requests: requests.map(({ id, name, email, requestedAt }) => ({
			id,
			name,
			email,
			requestedAt,
		})),
	};
}

export type ApproveSeatRequestResult =
	| {
			ok: true;
			status: "approved" | "declined" | "cancelled";
			seatAdded: boolean;
	  }
	| {
			ok: false;
			reason: "unavailable" | "needs_seat" | "quantity_changed" | "billing";
			message?: string;
			paymentUrl?: string;
	  };

class ApprovalStop extends Error {
	constructor(readonly result: ApproveSeatRequestResult) {
		super(result.ok ? "approved" : result.reason);
	}
}

export async function approveSeatRequest(input: {
	requestId: string;
	seatQuantity?: number;
}): Promise<ApproveSeatRequestResult> {
	const user = await requireUser();
	if (!seatRequestsEnabled() || typeof input?.requestId !== "string")
		return { ok: false, reason: "unavailable" };
	const confirmedQuantity = input.seatQuantity;
	if (
		confirmedQuantity !== undefined &&
		(!Number.isInteger(confirmedQuantity) ||
			confirmedQuantity < 1 ||
			confirmedQuantity > MAX_SEATS)
	)
		return { ok: false, reason: "unavailable" };

	const [request] = await db()
		.select({ organizationId: organizationSeatRequests.organizationId })
		.from(organizationSeatRequests)
		.where(eq(organizationSeatRequests.id, input.requestId))
		.limit(1);
	if (!request) return { ok: false, reason: "unavailable" };
	const organizationId = request.organizationId;
	const access = await requireOrganizationProSeatManager(
		user.id,
		organizationId,
	);

	let result: ApproveSeatRequestResult;
	let decidedNow = false;
	try {
		// The organization row lock serializes every approval in this
		// workspace, including the Stripe call, so a double click or two
		// admins approving at once see the first approval and never buy a
		// second seat for the same request.
		result = await db().transaction(
			async (tx): Promise<ApproveSeatRequestResult> => {
				const organization = await lockOrganization(tx, organizationId);
				if (!organization) return { ok: false, reason: "unavailable" };

				const [locked] = await tx
					.select({
						status: organizationSeatRequests.status,
						userId: organizationSeatRequests.userId,
						seatAdded: organizationSeatRequests.seatAdded,
					})
					.from(organizationSeatRequests)
					.where(eq(organizationSeatRequests.id, input.requestId))
					.for("update")
					.limit(1);
				if (!locked) return { ok: false, reason: "unavailable" };
				if (locked.status !== "pending")
					return {
						ok: true,
						status: locked.status,
						seatAdded: locked.seatAdded,
					};

				const decide = async (
					status: "approved" | "cancelled",
					seatAdded: boolean,
				) => {
					const updated = await tx
						.update(organizationSeatRequests)
						.set({
							status,
							seatAdded,
							decidedByUserId: user.id,
							decidedAt: new Date(),
						})
						.where(
							and(
								eq(organizationSeatRequests.id, input.requestId),
								eq(organizationSeatRequests.status, "pending"),
							),
						);
					if (affectedRows(updated) !== 1)
						throw new ApprovalStop({ ok: false, reason: "unavailable" });
					decidedNow = true;
					return { ok: true as const, status, seatAdded };
				};

				const [member] = await tx
					.select({
						id: organizationMembers.id,
						hasProSeat: organizationMembers.hasProSeat,
					})
					.from(organizationMembers)
					.where(
						and(
							eq(organizationMembers.organizationId, organizationId),
							eq(organizationMembers.userId, locked.userId),
						),
					)
					.for("update")
					.limit(1);
				if (!member || locked.userId === organization.ownerId)
					return decide("cancelled", false);
				if (member.hasProSeat) return decide("approved", false);

				let seatAdded = false;
				if (confirmedQuantity !== undefined) {
					// A seat freed since the confirmation is used instead. A plain
					// read: the purchase writes the owner's row on another
					// connection, which a lock taken here would block.
					const before = await loadSeatPool(
						tx,
						organizationId,
						access.ownerId,
						user.id,
						false,
					);
					if (before.spareSeats <= 0)
						seatAdded = await buySeatForApproval(
							tx,
							organizationId,
							access,
							user.id,
							confirmedQuantity,
						);
				}

				const pool = await loadSeatPool(
					tx,
					organizationId,
					access.ownerId,
					user.id,
					true,
				);
				if (!pool.provider || pool.spareSeats <= 0)
					throw new ApprovalStop({ ok: false, reason: "needs_seat" });

				await tx
					.update(organizationMembers)
					.set({ hasProSeat: true })
					.where(eq(organizationMembers.id, member.id));
				if (pool.provider.stripeSubscriptionId) {
					await tx
						.update(users)
						.set({
							thirdPartyStripeSubscriptionId:
								pool.provider.stripeSubscriptionId,
						})
						.where(eq(users.id, locked.userId));
				}
				return decide("approved", seatAdded);
			},
		);
	} catch (error) {
		if (!(error instanceof ApprovalStop)) throw error;
		result = error.result;
		decidedNow = false;
	}

	if (decidedNow && result.ok && result.status === "approved")
		trackServerEvent(user.id, "seat_request_approved", {
			organization_id: organizationId,
			seat_added: result.seatAdded,
		});
	if (result.ok && result.status === "approved") {
		revalidatePath("/dashboard/settings/organization");
		revalidatePath("/dashboard/settings/organization/members");
	}
	return result;
}

async function buySeatForApproval(
	tx: Transaction,
	organizationId: Organisation.OrganisationId,
	access: { role: string; ownerId: User.UserId },
	actorId: User.UserId,
	confirmedQuantity: number,
) {
	if (access.role !== "owner" || access.ownerId !== actorId)
		throw new ApprovalStop({ ok: false, reason: "needs_seat" });
	const [owner] = await tx
		.select({
			stripeSubscriptionId: users.stripeSubscriptionId,
			stripeCustomerId: users.stripeCustomerId,
		})
		.from(users)
		.where(eq(users.id, actorId))
		.limit(1);
	if (!owner?.stripeSubscriptionId || !owner.stripeCustomerId)
		throw new ApprovalStop({ ok: false, reason: "needs_seat" });

	let currentQuantity: number;
	try {
		const subscription = await stripe().subscriptions.retrieve(
			owner.stripeSubscriptionId,
		);
		const customerId =
			typeof subscription.customer === "string"
				? subscription.customer
				: subscription.customer.id;
		if (
			!isProSubscription(subscription) ||
			customerId !== owner.stripeCustomerId ||
			!subscription.items.data[0]
		)
			throw new ApprovalStop({ ok: false, reason: "needs_seat" });
		currentQuantity = subscription.items.data[0].quantity ?? 1;
	} catch (error) {
		if (error instanceof ApprovalStop) throw error;
		throw new ApprovalStop({
			ok: false,
			reason: "billing",
			message: "We couldn't reach billing. Nothing was charged. Try again.",
		});
	}

	// Seat quantities are absolute, so an approval that already bought this
	// seat (or a seat added elsewhere since the preview) is reused instead of
	// buying another one.
	if (currentQuantity >= confirmedQuantity) return false;
	if (confirmedQuantity !== currentQuantity + 1)
		throw new ApprovalStop({ ok: false, reason: "quantity_changed" });

	const change = await updateSeatQuantity(
		organizationId,
		confirmedQuantity,
	).catch((error: unknown) => {
		console.error("Couldn't confirm the seat purchase during approval", error);
		throw new ApprovalStop({
			ok: false,
			reason: "billing",
			message:
				"We couldn't confirm the seat change. Refresh and check your seats before trying again.",
		});
	});
	if (!change.success) {
		throw new ApprovalStop({
			ok: false,
			reason: "billing",
			message: change.message,
			paymentUrl: change.paymentUrl,
		});
	}
	trackServerEvent(actorId, "seat_request_seat_added", {
		organization_id: organizationId,
		seats: confirmedQuantity,
	});
	return true;
}

export type DeclineSeatRequestResult =
	| { ok: true }
	| { ok: false; reason: "unavailable" };

export async function declineSeatRequest(
	requestId: string,
): Promise<DeclineSeatRequestResult> {
	const user = await requireUser();
	if (!seatRequestsEnabled() || typeof requestId !== "string")
		return { ok: false, reason: "unavailable" };
	const [request] = await db()
		.select({ organizationId: organizationSeatRequests.organizationId })
		.from(organizationSeatRequests)
		.where(eq(organizationSeatRequests.id, requestId))
		.limit(1);
	if (!request) return { ok: false, reason: "unavailable" };
	await requireOrganizationProSeatManager(user.id, request.organizationId);

	const updated = await db()
		.update(organizationSeatRequests)
		.set({
			status: "declined",
			decidedByUserId: user.id,
			decidedAt: new Date(),
		})
		.where(
			and(
				eq(organizationSeatRequests.id, requestId),
				eq(organizationSeatRequests.status, "pending"),
			),
		);
	if (affectedRows(updated) === 1)
		trackServerEvent(user.id, "seat_request_declined", {
			organization_id: request.organizationId,
		});
	revalidatePath("/dashboard/settings/organization/members");
	return { ok: true };
}
