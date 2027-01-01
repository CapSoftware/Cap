import { User } from "@cap/web-domain";
import { eq, type InferSelectModel } from "drizzle-orm";
import { cache } from "react";
import { db } from "../";
import { users } from "../schema";
import { getServerSessionWithUser } from "./auth-options";

// One session check and users read per server render, shared by every caller
// in that render. Outside a render (route handlers, server actions) React's
// cache is a no-op, so each call checks the session again.
export const getSessionUser = cache(() => getServerSessionWithUser());

export const getSession = async () => {
	const { session } = await getSessionUser();

	return session;
};

export const getCurrentUser = cache(
	async (): Promise<InferSelectModel<typeof users> | null> => {
		const { session, user } = await getSessionUser();

		if (!session) return null;
		const userId = (session.user as { id: string }).id;
		if (user && user.id === userId) return user;

		const [currentUser] = await db()
			.select()
			.from(users)
			.where(eq(users.id, User.UserId.make(userId)));

		return currentUser ?? null;
	},
);

export const userSelectProps = users.$inferSelect;
