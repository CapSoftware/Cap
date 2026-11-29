import { User } from "@cap/web-domain";
import { eq, type InferSelectModel } from "drizzle-orm";
import { getServerSession } from "next-auth";
import { cache } from "react";
import { db } from "../";
import { users } from "../schema";
import { authOptions } from "./auth-options";

export const getSession = async () => {
	const session = await getServerSession(authOptions());

	return session;
};

export async function getBrowserCredentialSession() {
	const session = (await getSession()) as {
		user?: { id?: string };
		authSessionVersion?: number;
	} | null;
	const id = session?.user?.id;
	const authSessionVersion = session?.authSessionVersion;
	if (!id || typeof authSessionVersion !== "number") return null;
	return { id: User.UserId.make(id), authSessionVersion };
}

export const getCurrentUser = cache(
	async (): Promise<InferSelectModel<typeof users> | null> => {
		const session = await getServerSession(authOptions());
		const id = (session?.user as { id?: string } | undefined)?.id;
		if (!id) return null;

		const [currentUser] = await db()
			.select()
			.from(users)
			.where(eq(users.id, User.UserId.make(id)));

		return currentUser ?? null;
	},
);

export const userSelectProps = users.$inferSelect;
