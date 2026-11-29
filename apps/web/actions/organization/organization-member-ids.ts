import { db } from "@cap/database";
import { organizationMembers, spaces } from "@cap/database/schema";
import type { Organisation, User } from "@cap/web-domain";
import { and, eq, inArray } from "drizzle-orm";
import { getSpaceAccess, type SpaceAccess } from "./space-authorization";

type Transaction = Parameters<
	Parameters<ReturnType<typeof db>["transaction"]>[0]
>[0];

function selectOrganizationMemberIds(
	database: Pick<ReturnType<typeof db>, "select">,
	organizationId: Organisation.OrganisationId,
	userIds: User.UserId[],
) {
	return database
		.select({ userId: organizationMembers.userId })
		.from(organizationMembers)
		.where(
			and(
				eq(organizationMembers.organizationId, organizationId),
				inArray(organizationMembers.userId, userIds),
			),
		);
}

export async function filterUsersInOrganization(
	organizationId: Organisation.OrganisationId,
	organizationOwnerId: User.UserId,
	userIds: User.UserId[],
) {
	const uniqueUserIds = Array.from(new Set(userIds));
	if (uniqueUserIds.length === 0) return [];

	const rows = await selectOrganizationMemberIds(
		db(),
		organizationId,
		uniqueUserIds,
	);
	const allowedUserIds = new Set([
		organizationOwnerId,
		...rows.map((row) => row.userId),
	]);
	return uniqueUserIds.filter((id) => allowedUserIds.has(id));
}

export async function assertUsersBelongToOrganization(
	organizationId: Organisation.OrganisationId,
	organizationOwnerId: User.UserId,
	userIds: User.UserId[],
) {
	const uniqueUserIds = Array.from(new Set(userIds));
	const allowedUserIds = await filterUsersInOrganization(
		organizationId,
		organizationOwnerId,
		uniqueUserIds,
	);

	if (allowedUserIds.length !== uniqueUserIds.length) {
		throw new Error("All space members must belong to the organization");
	}
}

export async function lockSpaceMemberUpdate(
	tx: Transaction,
	access: SpaceAccess,
	actorId: User.UserId,
	requestedMemberIds: User.UserId[],
) {
	const candidateIds = [
		...new Set([...requestedMemberIds, access.createdById]),
	];
	const lockedMembers = await selectOrganizationMemberIds(
		tx,
		access.organizationId,
		[...new Set([...candidateIds, actorId])],
	)
		.orderBy(organizationMembers.userId)
		.for("update");
	const [space] = await tx
		.select({ id: spaces.id })
		.from(spaces)
		.where(
			and(
				eq(spaces.id, access.spaceId),
				eq(spaces.organizationId, access.organizationId),
			),
		)
		.limit(1)
		.for("update");
	if (!space) return null;

	const currentAccess = await getSpaceAccess(actorId, access.spaceId, tx);
	if (
		!currentAccess?.canManage ||
		currentAccess.organizationId !== access.organizationId ||
		currentAccess.createdById !== access.createdById
	) {
		return null;
	}

	const allowed = new Set([
		currentAccess.organizationOwnerId,
		...lockedMembers.map((member) => member.userId),
	]);
	return candidateIds.filter((id) => allowed.has(id));
}
