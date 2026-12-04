import { db } from "@cap/database";
import { users } from "@cap/database/schema";
import { User } from "@cap/web-domain";
import { eq } from "drizzle-orm";
import { verifyUnsubscribeToken } from "@/lib/email-unsubscribe";
import { unsubscribeFromMarketing } from "@/lib/marketing-consent";

export type UnsubscribeResult = "done" | "invalid" | "failed";

export async function unsubscribeWithToken(
	userId: unknown,
	token: unknown,
): Promise<UnsubscribeResult> {
	if (!verifyUnsubscribeToken(userId, token)) return "invalid";
	const [user] = await db()
		.select({ email: users.email })
		.from(users)
		.where(eq(users.id, User.UserId.make(userId)))
		.limit(1);
	if (!user) return "done";
	try {
		return (await unsubscribeFromMarketing(user.email)) ? "done" : "failed";
	} catch (error) {
		console.error("Email unsubscribe failed:", error);
		return "failed";
	}
}
