"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { notifications } from "@cap/database/schema";
import { and, eq, isNull } from "drizzle-orm";

export const markAsRead = async (notificationId?: string) => {
	const currentUser = await getCurrentUser();
	if (!currentUser) {
		throw new Error("User not found");
	}

	try {
		const now = new Date();
		await db()
			.update(notifications)
			.set({ readAt: now })
			.where(
				and(
					eq(notifications.recipientId, currentUser.id),
					isNull(notifications.readAt),
					notificationId
						? eq(notifications.id, notificationId)
						: eq(notifications.orgId, currentUser.activeOrganizationId),
				),
			);
	} catch (error) {
		console.log(error);
		throw new Error("Error marking notification(s) as read");
	}
};
