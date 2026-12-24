import { isUnsubscribeToken } from "@cap/database/emails/unsubscribe";
import { cookies } from "next/headers";

export const UNSUBSCRIBE_COOKIE = "cap_unsubscribe";

export const unsubscribeCookieOptions = {
	httpOnly: true,
	sameSite: "lax",
	secure: process.env.NODE_ENV === "production",
	path: "/unsubscribe",
	maxAge: 60 * 60,
} as const;

export async function unsubscribeAddress() {
	const link = new URLSearchParams(
		(await cookies()).get(UNSUBSCRIBE_COOKIE)?.value,
	);
	const email = link.get("email");
	return email && isUnsubscribeToken(email, link.get("token") ?? "")
		? email
		: null;
}
