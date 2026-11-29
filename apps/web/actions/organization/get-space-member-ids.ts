"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { hasSpaceOrganizationAccess } from "@cap/database/organization-pointer";
import { spaceMembers, spaces } from "@cap/database/schema";
import type { Space } from "@cap/web-domain";
import { and, eq } from "drizzle-orm";
import { getSpaceAccess } from "./space-authorization";

/**
 * The ids of a space's current members, for its edit form. Only someone who
 * can manage the space gets them, the same check `updateSpace` makes.
 */
export async function getSpaceMemberIds(
	spaceId: Space.SpaceId,
): Promise<string[] | null> {
	const user = await getCurrentUser();
	if (!user) return null;

	const access = await getSpaceAccess(user.id, spaceId);
	if (!access?.canManage) return null;

	const database = db();
	const members = await database
		.select({ userId: spaceMembers.userId })
		.from(spaceMembers)
		.innerJoin(spaces, eq(spaces.id, spaceMembers.spaceId))
		.where(
			and(
				eq(spaceMembers.spaceId, spaceId),
				hasSpaceOrganizationAccess(database, spaceMembers.userId),
			),
		);
	return members.map((member) => member.userId);
}
