"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { notifications } from "@cap/database/schema";
import { and, eq, inArray } from "drizzle-orm";
import { revalidatePath } from "next/cache";

export const markAsRead = async (notificationId?: string | string[]) => {
	const currentUser = await getCurrentUser();
	if (!currentUser) {
		throw new Error("User not found");
	}

	try {
		if (!(Array.isArray(notificationId) && notificationId.length === 0)) {
			const scope =
				notificationId === undefined
					? eq(notifications.orgId, currentUser.activeOrganizationId)
					: Array.isArray(notificationId)
						? inArray(notifications.id, notificationId)
						: eq(notifications.id, notificationId);
			const now = new Date();
			await db()
				.update(notifications)
				.set({ readAt: now })
				.where(and(eq(notifications.recipientId, currentUser.id), scope));
		}
	} catch (error) {
		console.log(error);
		throw new Error("Error marking notification(s) as read");
	}

	revalidatePath("/dashboard");
};
