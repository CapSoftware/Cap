import type { NextRequest } from "next/server";
import { unsubscribeWithToken } from "@/lib/email-unsubscribe-server";

export async function POST(request: NextRequest) {
	const result = await unsubscribeWithToken(
		request.nextUrl.searchParams.get("u"),
		request.nextUrl.searchParams.get("t"),
	);
	if (result === "invalid") {
		return Response.json({ error: "invalid_link" }, { status: 400 });
	}
	if (result === "failed") {
		return Response.json({ error: "unavailable" }, { status: 503 });
	}
	return Response.json({ unsubscribed: true });
}
