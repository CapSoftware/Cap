import "server-only";

import { db } from "@cap/database";
import {
	organizationMembers,
	organizationSeatRequests,
	organizations,
	users,
} from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { userIsPro } from "@cap/utils";
import type { Organisation, User } from "@cap/web-domain";
import { and, eq, exists, isNull } from "drizzle-orm";
import { alias } from "drizzle-orm/mysql-core";
import type { Organization } from "@/app/(org)/dashboard/dashboard-data";
import {
	type SeatRequestOffer,
	seatRequestIsOpen,
} from "@/lib/seat-request-state";
import { hasActiveDirectSubscription } from "@/utils/organization";

export const seatRequestsEnabled = () => serverEnv().CAP_SEAT_REQUESTS;

type OfferUser = NonNullable<Parameters<typeof userIsPro>[0]> & {
	id: User.UserId;
};

const seatHolders = alias(organizationMembers, "seat_holders");

export async function loadSeatRequestOffer(
	user: OfferUser,
	organizationId: Organisation.OrganisationId,
): Promise<SeatRequestOffer | null> {
	if (!seatRequestsEnabled() || userIsPro(user)) return null;

	const [row] = await db()
		.select({
			name: organizations.name,
			role: organizationMembers.role,
			hasProSeat: organizationMembers.hasProSeat,
			ownerSubscriptionId: users.stripeSubscriptionId,
			ownerSubscriptionStatus: users.stripeSubscriptionStatus,
			anySeat: exists(
				db()
					.select({ id: seatHolders.id })
					.from(seatHolders)
					.where(
						and(
							eq(seatHolders.organizationId, organizations.id),
							eq(seatHolders.hasProSeat, true),
						),
					),
			).mapWith((value) => Number(value) > 0),
			status: organizationSeatRequests.status,
			requestedAt: organizationSeatRequests.requestedAt,
			decidedAt: organizationSeatRequests.decidedAt,
		})
		.from(organizations)
		.innerJoin(
			organizationMembers,
			and(
				eq(organizationMembers.organizationId, organizations.id),
				eq(organizationMembers.userId, user.id),
			),
		)
		.innerJoin(users, eq(users.id, organizations.ownerId))
		.leftJoin(
			organizationSeatRequests,
			and(
				eq(organizationSeatRequests.organizationId, organizations.id),
				eq(organizationSeatRequests.userId, user.id),
			),
		)
		.where(
			and(
				eq(organizations.id, organizationId),
				isNull(organizations.tombstoneAt),
			),
		)
		.limit(1);

	if (!row || row.role !== "member" || row.hasProSeat) return null;
	const workspacePays =
		row.anySeat ||
		hasActiveDirectSubscription({
			id: "",
			stripeSubscriptionId: row.ownerSubscriptionId,
			stripeSubscriptionStatus: row.ownerSubscriptionStatus,
		});
	if (!workspacePays) return null;

	return {
		organizationId,
		organizationName: row.name,
		requested: row.status
			? seatRequestIsOpen(
					{
						status: row.status,
						requestedAt: row.requestedAt,
						decidedAt: row.decidedAt,
					},
					new Date(),
				)
			: false,
	};
}

export async function dashboardSeatRequestOffer(
	user: OfferUser,
	activeOrganization: Organization | null | undefined,
) {
	if (!activeOrganization || !seatRequestsEnabled() || userIsPro(user))
		return null;
	const viewer = activeOrganization.members.find(
		(member) => member.userId === user.id,
	);
	if (
		!viewer ||
		viewer.role !== "member" ||
		viewer.hasProSeat ||
		activeOrganization.organization.ownerId === user.id
	)
		return null;
	const workspacePays =
		activeOrganization.hasActiveProSeatProvider ||
		activeOrganization.members.some((member) => member.hasProSeat);
	if (!workspacePays) return null;
	return loadSeatRequestOffer(user, activeOrganization.organization.id);
}
