"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import {
	organizations,
	videoProcessingJobs,
	videos,
} from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { and, eq, sql } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import {
	type LinkExpiryAction,
	validateLinkExpiryInput,
} from "@/lib/link-expiry";

export type SetVideoLinkExpiryInput = {
	videoId: Video.VideoId;
	expiresAt: string | null;
	action: LinkExpiryAction | null;
};

export type SetVideoLinkExpiryResult =
	| {
			success: true;
			linkExpiresAt: string | null;
			linkExpiryAction: LinkExpiryAction | null;
	  }
	| {
			success: false;
			error: string;
	  };

const VIDEO_ID_PATTERN = /^[0-9A-Za-z_-]{1,64}$/;

export async function setVideoLinkExpiry(
	input: SetVideoLinkExpiryInput,
): Promise<SetVideoLinkExpiryResult> {
	try {
		const user = await getCurrentUser();
		if (!user) {
			return { success: false, error: "Unauthorized" };
		}

		if (
			!input ||
			typeof input.videoId !== "string" ||
			!VIDEO_ID_PATTERN.test(input.videoId)
		) {
			return { success: false, error: "Invalid video identifier." };
		}

		if (
			input.expiresAt !== null &&
			(typeof input.expiresAt !== "string" || input.expiresAt.length > 64)
		) {
			return {
				success: false,
				error: "Choose a valid expiration date and time.",
			};
		}

		const now = new Date();
		const validated =
			input.expiresAt === null
				? null
				: validateLinkExpiryInput(
						{
							expiresAt: input.expiresAt,
							action: input.action,
						},
						now,
					);
		if (validated && !validated.ok) {
			return { success: false, error: validated.error };
		}

		// Lock the video row against `prepareDeleteExpired` so a purge cannot
		// start (or finish) concurrently with an owner extending or clearing expiry.
		const outcome = await db().transaction(
			async (tx): Promise<SetVideoLinkExpiryResult> => {
				const [cap] = await tx
					.select({
						id: videos.id,
						ownerId: videos.ownerId,
						orgId: videos.orgId,
						public: videos.public,
						archivedAt: videos.archivedAt,
						linkExpiresAt: videos.linkExpiresAt,
						linkExpiryAction: videos.linkExpiryAction,
					})
					.from(videos)
					.where(eq(videos.id, input.videoId))
					.limit(1)
					.for("update");

				if (!cap || cap.ownerId !== user.id) {
					return { success: false, error: "Unauthorized" };
				}

				const [org] = await tx
					.select({ tombstoneAt: organizations.tombstoneAt })
					.from(organizations)
					.where(eq(organizations.id, cap.orgId))
					.limit(1);
				if (org?.tombstoneAt) {
					return { success: false, error: "Unauthorized" };
				}

				const [deletingJob] = await tx
					.select({ videoId: videoProcessingJobs.videoId })
					.from(videoProcessingJobs)
					.where(
						and(
							eq(videoProcessingJobs.videoId, cap.id),
							eq(videoProcessingJobs.errorCode, "video-deleting"),
						),
					)
					.limit(1);

				if (
					deletingJob ||
					(cap.linkExpiryAction === "delete" &&
						cap.linkExpiresAt !== null &&
						cap.linkExpiresAt.getTime() <= now.getTime())
				) {
					return {
						success: false,
						error:
							"This Cap has already expired and is scheduled for deletion.",
					};
				}

				if (!validated) {
					await tx
						.update(videos)
						.set({
							linkExpiresAt: null,
							linkExpiryAction: null,
							updatedAt: sql`${videos.updatedAt}`,
						})
						.where(eq(videos.id, cap.id));

					return {
						success: true,
						linkExpiresAt: null,
						linkExpiryAction: null,
					};
				}

				if (validated.action === "private" && !cap.public) {
					return {
						success: false,
						error: "Turn on link sharing before setting auto-private.",
					};
				}

				if (validated.action === "archive" && cap.archivedAt && !cap.public) {
					return {
						success: false,
						error: "This Cap is already archived and private.",
					};
				}

				await tx
					.update(videos)
					.set({
						linkExpiresAt: validated.expiresAt,
						linkExpiryAction: validated.action,
						linkExpiredAt: null,
						updatedAt: sql`${videos.updatedAt}`,
					})
					.where(eq(videos.id, cap.id));

				return {
					success: true,
					linkExpiresAt: validated.expiresAt.toISOString(),
					linkExpiryAction: validated.action,
				};
			},
		);

		if (outcome.success) {
			revalidatePath("/dashboard/caps");
			revalidatePath("/dashboard/caps/archived");
			revalidatePath("/dashboard/folder/[id]", "page");
			revalidatePath("/dashboard/spaces/[spaceId]", "page");
			revalidatePath(`/s/${input.videoId}`);
			revalidatePath(`/embed/${input.videoId}`);
		}

		return outcome;
	} catch (error) {
		console.error("Error updating video link expiration:", error);
		return {
			success: false,
			error: "Could not update link expiration. Try again.",
		};
	}
}
