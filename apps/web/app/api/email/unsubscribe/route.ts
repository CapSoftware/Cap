import { isUnsubscribeToken } from "@cap/database/emails/unsubscribe";
import { NextResponse } from "next/server";
import {
	UNSUBSCRIBE_COOKIE,
	unsubscribeCookieOptions,
	unsubscribeCookieValue,
} from "@/lib/unsubscribe-cookie";

// Moves the signed address out of the page's own URL, which analytics record.
export function GET(request: Request) {
	const { searchParams } = new URL(request.url);
	const email = searchParams.get("email") ?? "";
	const token = searchParams.get("token") ?? "";
	const valid = isUnsubscribeToken(email, token);
	const response = new NextResponse(null, {
		status: 303,
		headers: {
			Location: valid ? "/unsubscribe" : "/unsubscribe?invalid=1",
			"Cache-Control": "no-store",
		},
	});
	if (valid) {
		response.cookies.set(
			UNSUBSCRIBE_COOKIE,
			unsubscribeCookieValue({ email, token }),
			unsubscribeCookieOptions,
		);
	}
	return response;
}
