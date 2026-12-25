"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { nanoIdLength } from "@cap/database/helpers";
import { spaceMembers, spaces } from "@cap/database/schema";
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

	const submittedUserIds = Array.from(
		new Set(submittedMembers.map((member) => member.userId)),
	);
	const roleByUserId = new Map(
		submittedMembers.map((member) => [member.userId, member.role]),
	);
	const now = new Date();
	const count = await db().transaction(async (tx) => {
		// Removing someone from the organization locks its spaces too, so this
		// reads the members either before that starts or after it commits.
		await tx
			.select({ id: spaces.id })
			.from(spaces)
			.where(eq(spaces.id, spaceId))
			.for("update");
		const allowedMemberIds = new Set(
			await filterUsersInOrganization(
				access.organizationId,
				access.organizationOwnerId,
				[...submittedUserIds, access.createdById],
				tx,
			),
		);
		if (submittedUserIds.some((userId) => !allowedMemberIds.has(userId))) {
			throw new Error("All space members must belong to the organization");
		}
		const allMemberIds = allowedMemberIds.has(access.createdById)
			? Array.from(new Set([...submittedUserIds, access.createdById]))
			: submittedUserIds;
		const values = allMemberIds.map((userId) => ({
			id: uuidv4().substring(0, nanoIdLength),
			spaceId,
			userId,
			role:
				userId === access.createdById
					? ("admin" as const)
					: ((roleByUserId.get(userId) as SpaceRole | undefined) ?? "member"),
			createdAt: now,
			updatedAt: now,
		}));

		await tx.delete(spaceMembers).where(eq(spaceMembers.spaceId, spaceId));
		if (values.length > 0) {
			await tx.insert(spaceMembers).values(values);
		}
		return allMemberIds.length;
	});

	revalidatePath(`/dashboard/spaces/${spaceId}`);
	return { success: true, count };
}
