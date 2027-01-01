"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import { AD_CLICK_COOKIE, parseAdClickCookie } from "@cap/database/referrals";
import { users } from "@cap/database/schema";
import { sql } from "drizzle-orm";
import { cookies } from "next/headers";
import { userPreferencesObject } from "@/lib/user-preferences-sql";

const SIGNUP_TRACKING_WINDOW_MS = 7 * 24 * 60 * 60 * 1000;

type UserPreferences = {
	notifications?: {
		pauseComments: boolean;
		pauseReplies: boolean;
		pauseViews: boolean;
		pauseReactions: boolean;
	};
	trackedEvents?: {
		user_signed_up?: boolean;
	};
} | null;

const getAffectedRows = (result: unknown) => {
	if (Array.isArray(result)) {
		return (
			(result[0] as { affectedRows?: number } | undefined)?.affectedRows ?? 0
		);
	}

	return (result as { affectedRows?: number } | undefined)?.affectedRows ?? 0;
};

const getCreatedAtTime = (value: unknown) => {
	if (value instanceof Date) {
		return value.getTime();
	}

	if (typeof value === "string" || typeof value === "number") {
		const parsed = new Date(value).getTime();
		return Number.isNaN(parsed) ? null : parsed;
	}

	return null;
};

const readAdClick = async () => {
	try {
		return parseAdClickCookie((await cookies()).get(AD_CLICK_COOKIE)?.value);
	} catch {
		return null;
	}
};

export async function checkAndMarkUserSignedUpTracked(): Promise<{
	shouldTrack: boolean;
}> {
	const currentUser = await getCurrentUser();
	if (!currentUser) {
		return { shouldTrack: false };
	}

	try {
		const prefs = currentUser.preferences as UserPreferences;
		const alreadyTracked = Boolean(prefs?.trackedEvents?.user_signed_up);

		if (alreadyTracked) {
			return { shouldTrack: false };
		}

		const createdAtTime = getCreatedAtTime(currentUser.created_at);

		if (
			createdAtTime === null ||
			Date.now() - createdAtTime > SIGNUP_TRACKING_WINDOW_MS
		) {
			return { shouldTrack: false };
		}

		const preferences = userPreferencesObject();
		// JSON_SET only adds a member whose parent exists, so trackedEvents is
		// written as a whole object rather than through the nested path.
		const trackedEvents = sql`IF(JSON_TYPE(JSON_EXTRACT(${preferences}, '$.trackedEvents')) = 'OBJECT', JSON_EXTRACT(${preferences}, '$.trackedEvents'), JSON_OBJECT())`;
		const tracked = sql`JSON_SET(${preferences}, '$.trackedEvents', JSON_SET(${trackedEvents}, '$.user_signed_up', true))`;
		const adClick = await readAdClick();
		const result = await db()
			.update(users)
			.set({
				// JSON_INSERT never replaces an adClick that is already stored.
				preferences: adClick
					? sql`JSON_INSERT(${tracked}, '$.adClick', CAST(${JSON.stringify(adClick)} AS JSON))`
					: tracked,
			})
			.where(
				// JSON_CONTAINS is NULL when the path is missing, which `= 0` never matches.
				sql`(${users.id} = ${currentUser.id}) AND IFNULL(JSON_CONTAINS(${preferences}, CAST(true AS JSON), '$.trackedEvents.user_signed_up'), 0) = 0`,
			);

		return { shouldTrack: getAffectedRows(result) > 0 };
	} catch {
		return { shouldTrack: false };
	}
}
