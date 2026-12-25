import { User } from "@cap/web-domain";
import { eq, type InferSelectModel } from "drizzle-orm";
import { cache } from "react";
import { db } from "../";
import { users } from "../schema";
import { getServerSessionWithUser } from "./auth-options";
import { isCreatorEmail } from "./creator-access";

// One session check and users read per server render, shared by every caller
// in that render. Outside a render (route handlers, server actions) React's
// cache is a no-op, so each call checks the session again.
export const getSessionUser = cache(() => getServerSessionWithUser());

export const getSession = async () => {
	const { session } = await getSessionUser();

	return session;
};

/**
 * The signed-in user. An account outside CAP_CREATOR_EMAILS counts as signed
 * out, so code that creates or manages content refuses it without a check of
 * its own. Pass "viewer" only to watch or comment.
 */
export const getCurrentUser = cache(
	async (
		access: "creator" | "viewer" = "creator",
	): Promise<InferSelectModel<typeof users> | null> => {
		const { session, user } = await getSessionUser();

		if (!session) return null;
		const userId = (session.user as { id: string }).id;
		let currentUser = user && user.id === userId ? user : undefined;
		if (!currentUser) {
			[currentUser] = await db()
				.select()
				.from(users)
				.where(eq(users.id, User.UserId.make(userId)));
		}

		if (!currentUser) return null;
		return access === "viewer" || isCreatorEmail(currentUser.email)
			? currentUser
			: null;
	},
);

export const userSelectProps = users.$inferSelect;
