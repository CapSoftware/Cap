"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { nanoIdLength } from "@cap/database/helpers";
import { spaceMembers } from "@cap/database/schema";
import { Space, User } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { v4 as uuidv4 } from "uuid";
import { z } from "zod";
import {
	assertUsersBelongToOrganization,
	filterUsersInOrganization,
} from "@/actions/organization/organization-member-ids";
import { requireSpaceManager } from "@/actions/organization/space-authorization";
import { normalizeSpaceRole, type SpaceRole } from "@/lib/permissions/roles";

const spaceRole = z.preprocess(
	(value) => (value === "Admin" ? "admin" : value),
	z.union([z.literal("admin"), z.literal("member")]),
);

const spaceMemberRoleSchema = z.object({
	userId: z.string().transform((v) => User.UserId.make(v)),
	role: spaceRole,
});

const setSpaceMembersSchema = z.object({
	spaceId: z
		.string()
		.transform((v) => Space.SpaceId.make(v) as Space.SpaceIdOrOrganisationId),
	userIds: z.array(z.string().transform((v) => User.UserId.make(v))),
	role: spaceRole.default("member"),
	members: z.array(spaceMemberRoleSchema).optional(),
});

export async function setSpaceMembers(
	data: z.infer<typeof setSpaceMembersSchema>,
) {
	const validation = setSpaceMembersSchema.safeParse(data);
	if (!validation.success) {
		throw new Error("Invalid input");
	}
	const currentUser = await getCurrentUser();
	if (!currentUser) {
		throw new Error("Unauthorized");
	}
	const { spaceId, userIds, role, members } = validation.data;

	const access = await requireSpaceManager(currentUser.id, spaceId);

	const submittedMembers =
		members?.map((member) => ({
			userId: member.userId,
			role: normalizeSpaceRole(member.role) ?? "member",
		})) ??
		userIds.map((userId) => ({
			userId,
			role: normalizeSpaceRole(role) ?? "member",
		}));

	await assertUsersBelongToOrganization(
		access.organizationId,
		access.organizationOwnerId,
		submittedMembers.map((member) => member.userId),
	);

	const roleByUserId = new Map(
		submittedMembers.map((member) => [member.userId, member.role]),
	);
	// The creator stays an admin only while they are still in the organization.
	const creator = await filterUsersInOrganization(
		access.organizationId,
		access.organizationOwnerId,
		[access.createdById],
	);
	const allMemberIds = Array.from(
		new Set([...submittedMembers.map((member) => member.userId), ...creator]),
	);
	const now = new Date();
	const values = allMemberIds.map((userId) => {
		return {
			id: uuidv4().substring(0, nanoIdLength),
			spaceId,
			userId,
			role:
				userId === access.createdById
					? ("admin" as const)
					: ((roleByUserId.get(userId) as SpaceRole | undefined) ?? "member"),
			createdAt: now,
			updatedAt: now,
		};
	});

	await db().delete(spaceMembers).where(eq(spaceMembers.spaceId, spaceId));
	if (values.length > 0) await db().insert(spaceMembers).values(values);

	revalidatePath(`/dashboard/spaces/${spaceId}`);
	return { success: true, count: allMemberIds.length };
}
