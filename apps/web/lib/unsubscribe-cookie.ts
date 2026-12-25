import { isUnsubscribeToken } from "@cap/database/emails/unsubscribe";
import { serverEnv } from "@cap/env";
import { cookies } from "next/headers";

export const UNSUBSCRIBE_COOKIE = "cap_unsubscribe";

export const unsubscribeCookieOptions = () =>
	({
		httpOnly: true,
		sameSite: "lax",
		secure: serverEnv().WEB_URL.startsWith("https://"),
		path: "/unsubscribe",
		maxAge: 24 * 60 * 60,
	}) as const;

export const unsubscribeCookieValue = (link: {
	email: string;
	token: string;
	status?: "done" | "failed";
}) => Buffer.from(JSON.stringify(link)).toString("base64url");

const parseUnsubscribeCookie = (value: string) => {
	try {
		return new Map<string, unknown>(
			Object.entries(JSON.parse(Buffer.from(value, "base64url").toString())),
		);
	} catch {
		return new Map<string, unknown>();
	}
};

export async function readUnsubscribeCookie() {
	const link = parseUnsubscribeCookie(
		(await cookies()).get(UNSUBSCRIBE_COOKIE)?.value ?? "",
	);
	const email = String(link.get("email") ?? "");
	const token = String(link.get("token") ?? "");
	return isUnsubscribeToken(email, token)
		? { email, token, status: link.get("status") }
		: null;
}
