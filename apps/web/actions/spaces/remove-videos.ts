"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { sharedVideos, spaceVideos, videos } from "@cap/database/schema";
import type { Space, Video } from "@cap/web-domain";
import { and, DrizzleQueryError, eq, inArray } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { requireOrganizationSettingsManager } from "@/actions/organization/authorization";
import { getSpaceAccess } from "@/actions/organization/space-authorization";

class RemoveVideosError extends Error {}

export async function removeVideosFromSpace(
	spaceId: Space.SpaceIdOrOrganisationId,
	videoIds: Video.VideoId[],
) {
	try {
		const user = await getCurrentUser();

		if (!user || !user.id) {
			throw new RemoveVideosError("Unauthorized");
		}

		if (!spaceId || !videoIds || videoIds.length === 0) {
			throw new RemoveVideosError("Missing required data");
		}

		const isAllSpacesEntry = user.activeOrganizationId === spaceId;

		if (isAllSpacesEntry) {
			try {
				await requireOrganizationSettingsManager(user.id, spaceId);
			} catch (error) {
				if (!(error instanceof Error) || error instanceof DrizzleQueryError)
					throw error;
				throw new RemoveVideosError(error.message);
			}
		} else {
			const access = await getSpaceAccess(user.id, spaceId);
			if (!access?.canManage) {
				throw new RemoveVideosError(
					"You don't have permission to remove videos from this space",
				);
			}
		}

		const userVideos = await db()
			.select({ id: videos.id })
			.from(videos)
			.where(and(eq(videos.ownerId, user.id), inArray(videos.id, videoIds)));

		const validVideoIds = userVideos.map((v) => v.id);

		if (validVideoIds.length === 0) {
			throw new RemoveVideosError("No valid videos found");
		}

		if (isAllSpacesEntry) {
			await db()
				.delete(sharedVideos)
				.where(
					and(
						eq(sharedVideos.organizationId, spaceId),
						inArray(sharedVideos.videoId, validVideoIds),
					),
				);
		} else {
			await db()
				.delete(spaceVideos)
				.where(
					and(
						eq(spaceVideos.spaceId, spaceId),
						inArray(spaceVideos.videoId, validVideoIds),
					),
				);
		}

		revalidatePath(`/dashboard/spaces/${spaceId}`);

		return {
			success: true,
			message: `Removed ${validVideoIds.length} video(s) from ${isAllSpacesEntry ? "organization" : "space"} and folders`,
			deletedCount: validVideoIds.length,
		};
	} catch (error) {
		console.error("Error removing videos from space:", error);
		return {
			success: false,
			error:
				error instanceof RemoveVideosError
					? error.message
					: "Failed to remove videos from space",
		};
	}
}
