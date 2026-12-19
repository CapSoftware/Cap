import { db } from "@cap/database";
import { organizationMembers } from "@cap/database/schema";
import { type Organisation, User } from "@cap/web-domain";
import { and, eq, inArray } from "drizzle-orm";

type OrganizationMemberExecutor =
	| ReturnType<typeof db>
	| Parameters<Parameters<ReturnType<typeof db>["transaction"]>[0]>[0];

type OrganizationMemberFilterOptions = {
	executor?: OrganizationMemberExecutor;
	forUpdate?: boolean;
};

export async function filterUsersInOrganization(
	organizationId: Organisation.OrganisationId,
	organizationOwnerId: User.UserId,
	userIds: User.UserId[],
	options?: OrganizationMemberFilterOptions,
) {
	const uniqueUserIds = Array.from(new Set(userIds));
	if (uniqueUserIds.length === 0) return [];

	const executor = options?.executor ?? db();
	const query = executor
		.select({ userId: organizationMembers.userId })
		.from(organizationMembers)
		.where(
			and(
				eq(organizationMembers.organizationId, organizationId),
				inArray(
					organizationMembers.userId,
					uniqueUserIds.map((id) => User.UserId.make(id)),
				),
			),
		);
	const rows = await (options?.forUpdate ? query.for("update") : query);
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
