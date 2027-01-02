"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { users } from "@cap/database/schema";
import { eq, sql } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import { userPreferencesObject } from "@/lib/user-preferences-sql";

export const updatePreferences = async ({
	notifications,
}: {
	notifications: {
		pauseComments: boolean;
		pauseReplies: boolean;
		pauseViews: boolean;
		pauseReactions: boolean;
		pauseAnonViews?: boolean;
		pauseSlackFirstView?: boolean;
	};
}) => {
	const currentUser = await getCurrentUser();
	if (!currentUser) {
		throw new Error("User not found");
	}

	try {
		await db()
			.update(users)
			.set({
				preferences: sql`JSON_SET(${userPreferencesObject()}, '$.notifications', CAST(${JSON.stringify(notifications)} AS JSON))`,
			})
			.where(eq(users.id, currentUser.id));
		revalidatePath("/dashboard");
	} catch (error) {
		console.log(error);
		throw new Error("Error updating preferences");
	}
};
