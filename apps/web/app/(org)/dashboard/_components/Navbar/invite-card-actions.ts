"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { users } from "@cap/database/schema";
import { eq, sql } from "drizzle-orm";
import { userPreferencesObject } from "@/lib/user-preferences-sql";

export async function dismissInviteCard() {
	const user = await getCurrentUser();
	if (!user) throw new Error("Unauthorized");
	await db()
		.update(users)
		.set({
			preferences: sql`JSON_SET(${userPreferencesObject()}, '$.inviteCardDismissedAt', ${new Date().toISOString()})`,
		})
		.where(eq(users.id, user.id));
}
