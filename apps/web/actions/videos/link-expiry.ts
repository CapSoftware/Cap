"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { videos } from "@cap/database/schema";
import type { Video } from "@cap/web-domain";
import { eq, sql } from "drizzle-orm";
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

export async function setVideoLinkExpiry(
	input: SetVideoLinkExpiryInput,
): Promise<SetVideoLinkExpiryResult> {
	try {
		const user = await getCurrentUser();
		if (!user) {
			return { success: false, error: "Unauthorized" };
		}

		const [cap] = await db()
			.select({
				id: videos.id,
				ownerId: videos.ownerId,
				public: videos.public,
				linkExpiresAt: videos.linkExpiresAt,
				linkExpiryAction: videos.linkExpiryAction,
			})
			.from(videos)
			.where(eq(videos.id, input.videoId))
			.limit(1);

		if (!cap || cap.ownerId !== user.id) {
			return { success: false, error: "Unauthorized" };
		}

		const now = new Date();
		// Once a delete deadline has passed, the background purge may already be
		// deleting storage objects; refuse mutation to avoid half-deleted state.
		if (
			cap.linkExpiryAction === "delete" &&
			cap.linkExpiresAt &&
			cap.linkExpiresAt.getTime() <= now.getTime()
		) {
			return {
				success: false,
				error: "This Cap has already expired and is scheduled for deletion.",
			};
		}

		if (input.expiresAt === null) {
			await db()
				.update(videos)
				.set({
					linkExpiresAt: null,
					linkExpiryAction: null,
					updatedAt: sql`${videos.updatedAt}`,
				})
				.where(eq(videos.id, cap.id));

			revalidatePath("/dashboard/caps");
			revalidatePath("/dashboard/caps/archived");
			revalidatePath("/dashboard/folder/[id]", "page");
			revalidatePath(`/s/${cap.id}`);

			return {
				success: true,
				linkExpiresAt: null,
				linkExpiryAction: null,
			};
		}

		const validated = validateLinkExpiryInput(
			{
				expiresAt: input.expiresAt,
				action: input.action,
			},
			now,
		);
		if (!validated.ok) {
			return { success: false, error: validated.error };
		}

		if (validated.action === "private" && !cap.public) {
			return {
				success: false,
				error: "Turn on link sharing before setting auto-private.",
			};
		}

		await db()
			.update(videos)
			.set({
				linkExpiresAt: validated.expiresAt,
				linkExpiryAction: validated.action,
				linkExpiredAt: null,
				updatedAt: sql`${videos.updatedAt}`,
			})
			.where(eq(videos.id, cap.id));

		revalidatePath("/dashboard/caps");
		revalidatePath("/dashboard/caps/archived");
		revalidatePath("/dashboard/folder/[id]", "page");
		revalidatePath(`/s/${cap.id}`);

		return {
			success: true,
			linkExpiresAt: validated.expiresAt.toISOString(),
			linkExpiryAction: validated.action,
		};
	} catch (error) {
		console.error("Error updating video link expiration:", error);
		return {
			success: false,
			error: "Could not update link expiration. Try again.",
		};
	}
}
