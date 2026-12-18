"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { nanoId } from "@cap/database/helpers";
import {
	organizationMembers,
	organizations,
	sharedVideos,
	spaces,
	spaceVideos,
	videos,
} from "@cap/database/schema";
import type { Organisation, Space, Video } from "@cap/web-domain";
import { and, eq, gt, inArray, isNull, ne, or, sql } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { getSpaceAccess } from "@/actions/organization/space-authorization";
import {
	type LinkAccessChoice,
	linkAccessSettingsPatch,
	resolveLinkAccessWrite,
} from "@/lib/link-access";

interface ShareCapParams {
	capId: Video.VideoId;
	spaceIds: Space.SpaceIdOrOrganisationId[];
	public?: boolean;
	linkAccess?: LinkAccessChoice;
	keepExisting?: boolean;
}

export async function shareCap({
	capId,
	spaceIds,
	public: isPublic,
	linkAccess,
	keepExisting = false,
}: ShareCapParams) {
	try {
		const user = await getCurrentUser();
		if (!user) {
			return { success: false, error: "Unauthorized" };
		}

		const [cap] = await db().select().from(videos).where(eq(videos.id, capId));
		if (!cap || cap.ownerId !== user.id) {
			return { success: false, error: "Unauthorized" };
		}

		const nowMs = Date.now();
		if (
			cap.linkExpiryAction === "delete" &&
			cap.linkExpiresAt !== null &&
			cap.linkExpiresAt.getTime() <= nowMs
		) {
			return {
				success: false,
				error: "This Cap has already expired and is scheduled for deletion.",
			};
		}

		if (linkAccess === "anyone") {
			const [organization] = await db()
				.select({ settings: organizations.settings })
				.from(organizations)
				.where(eq(organizations.id, cap.orgId));
			if (organization?.settings?.allowPublicLinkOverride !== true) {
				return {
					success: false,
					error:
						"Your organization doesn't allow opening individual links to anyone",
				};
			}
		}

		const userOrganizations = await db()
			.select({
				organizationId: organizationMembers.organizationId,
			})
			.from(organizationMembers)
			.where(eq(organizationMembers.userId, user.id));

		const userOrganizationIds = userOrganizations.map(
			(org) => org.organizationId,
		);

		const directOrgIds = await db()
			.select()
			.from(organizations)
			.where(
				and(
					inArray(organizations.id, spaceIds as Organisation.OrganisationId[]),
					inArray(organizations.id, userOrganizationIds),
				),
			)
			.then((orgs) => orgs.map((org) => org.id));

		const spacesData = await db()
			.select()
			.from(spaces)
			.where(
				and(
					inArray(spaces.id, spaceIds),
					inArray(spaces.organizationId, userOrganizationIds),
				),
			);

		const currentSpaceVideos = await db()
			.select()
			.from(spaceVideos)
			.where(eq(spaceVideos.videoId, capId));
		const existingSpaceIds = new Set(currentSpaceVideos.map((s) => s.spaceId));

		for (const space of spacesData) {
			if (space.privacy === "Public" || existingSpaceIds.has(space.id))
				continue;
			const access = await getSpaceAccess(user.id, space.id);
			if (!access || (!access.canManage && !access.spaceRole)) {
				return { success: false, error: "Unauthorized" };
			}
		}

		const organizationIds = directOrgIds;

		const currentSharedOrganizations = await db()
			.select()
			.from(sharedVideos)
			.where(eq(sharedVideos.videoId, capId));

		const orgIdsToRemove = keepExisting
			? []
			: currentSharedOrganizations
					.filter((s) => !organizationIds.includes(s.organizationId))
					.map((s) => s.organizationId);
		if (orgIdsToRemove.length > 0) {
			await db()
				.delete(sharedVideos)
				.where(
					and(
						eq(sharedVideos.videoId, capId),
						inArray(sharedVideos.organizationId, orgIdsToRemove),
					),
				);
		}

		const existingOrgIds = new Set(
			currentSharedOrganizations.map((s) => s.organizationId),
		);
		const newOrgEntries = organizationIds
			.filter((id) => !existingOrgIds.has(id))
			.map((organizationId) => ({
				id: nanoId(),
				videoId: capId,
				organizationId,
				sharedByUserId: user.id,
			}));
		if (newOrgEntries.length > 0) {
			await db().insert(sharedVideos).values(newOrgEntries);
		}

		const spacesIds = spacesData.map((space) => space.id);

		const spaceIdsToRemove = keepExisting
			? []
			: currentSpaceVideos
					.filter((s) => !spacesIds.includes(s.spaceId))
					.map((s) => s.spaceId);
		if (spaceIdsToRemove.length > 0) {
			await db()
				.delete(spaceVideos)
				.where(
					and(
						eq(spaceVideos.videoId, capId),
						inArray(spaceVideos.spaceId, spaceIdsToRemove),
					),
				);
		}

		const newSpaceEntries = spacesIds
			.filter((id) => !existingSpaceIds.has(id))
			.map((spaceId) => ({
				id: nanoId(),
				videoId: capId,
				spaceId,
				addedById: user.id,
			}));
		if (newSpaceEntries.length > 0) {
			await db().insert(spaceVideos).values(newSpaceEntries);
		}

		const nextLinkAccess = resolveLinkAccessWrite(isPublic, linkAccess);
		const linkAccessPatch =
			nextLinkAccess === undefined
				? {}
				: { settings: linkAccessSettingsPatch(nextLinkAccess) };
		const now = new Date();
		// Drizzle emits SET columns in schema order (linkExpiresAt before
		// linkExpiryAction) and MySQL evaluates SET left-to-right, so the
		// linkExpiryAction CASE also clears when linkExpiresAt just became NULL.
		const expiryPatch =
			isPublic === true
				? {
						linkExpiredAt: null,
						linkExpiresAt: sql<Date | null>`CASE WHEN ${videos.linkExpiresAt} IS NOT NULL AND ${videos.linkExpiresAt} <= ${now} AND (${videos.linkExpiryAction} IS NULL OR ${videos.linkExpiryAction} <> 'delete') THEN NULL ELSE ${videos.linkExpiresAt} END`,
						linkExpiryAction: sql<Video.LinkExpiryAction | null>`CASE WHEN ${videos.linkExpiresAt} IS NULL OR (${videos.linkExpiresAt} <= ${now} AND (${videos.linkExpiryAction} IS NULL OR ${videos.linkExpiryAction} <> 'delete')) THEN NULL ELSE ${videos.linkExpiryAction} END`,
					}
				: isPublic === false
					? {
							linkExpiresAt: sql<Date | null>`CASE WHEN ${videos.linkExpiryAction} = 'private' THEN NULL ELSE ${videos.linkExpiresAt} END`,
							linkExpiryAction: sql<Video.LinkExpiryAction | null>`CASE WHEN ${videos.linkExpiryAction} = 'private' THEN NULL ELSE ${videos.linkExpiryAction} END`,
						}
					: {};
		const notDueDelete = or(
			isNull(videos.linkExpiresAt),
			gt(videos.linkExpiresAt, now),
			isNull(videos.linkExpiryAction),
			ne(videos.linkExpiryAction, "delete"),
		);

		if (typeof isPublic === "boolean") {
			await db()
				.update(videos)
				.set({ public: isPublic, ...linkAccessPatch, ...expiryPatch })
				.where(and(eq(videos.id, capId), notDueDelete));
		} else if (nextLinkAccess !== undefined) {
			await db()
				.update(videos)
				.set(linkAccessPatch)
				.where(and(eq(videos.id, capId), notDueDelete));
		}

		revalidatePath("/dashboard/caps");
		revalidatePath(`/dashboard/caps/${capId}`);
		revalidatePath(`/s/${capId}`);
		revalidatePath(`/embed/${capId}`);
		return { success: true };
	} catch (error) {
		console.error("Error sharing cap:", error);
		return { success: false, error: "Failed to update sharing settings" };
	}
}
