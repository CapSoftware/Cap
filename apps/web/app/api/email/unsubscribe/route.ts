import { NextResponse } from "next/server";
import {
	UNSUBSCRIBE_COOKIE,
	unsubscribeCookieOptions,
} from "@/lib/unsubscribe-cookie";

// Moves the signed address out of the page's own URL, which analytics record.
export function GET(request: Request) {
	const { searchParams } = new URL(request.url);
	const link = new URLSearchParams({
		email: searchParams.get("email") ?? "",
		token: searchParams.get("token") ?? "",
	});
	const response = new NextResponse(null, {
		status: 303,
		headers: { Location: "/unsubscribe", "Cache-Control": "no-store" },
	});
	response.cookies.set(
		UNSUBSCRIBE_COOKIE,
		link.toString(),
		unsubscribeCookieOptions,
	);
	return response;
}
