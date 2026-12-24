import { buildEnv } from "@cap/env";
import { createRouteHandler } from "@openpanel/nextjs/server";
import { NextRequest } from "next/server";
import { withoutGiftSecrets } from "@/lib/checkout/pro-gift";

// First-party proxy for OpenPanel so ingestion (and the SDK script) is served
// from our own origin instead of a third-party host that ad blockers drop.
//
// The handler serves two paths under this route:
//   GET  /api/op/op1.js  -> proxies + caches the OpenPanel SDK script
//   POST /api/op/track   -> forwards the event payload to `apiUrl`
//
// `apiUrl` falls back to OpenPanel cloud inside the SDK when undefined, which
// is harmless: without NEXT_PUBLIC_OPENPANEL_CLIENT_ID nothing ever calls this.
const apiUrl = buildEnv.NEXT_PUBLIC_OPENPANEL_API_URL?.replace(/\/+$/, "");

// The handler's upstream fetches have no timeout; cap the function instead so
// a hung OpenPanel can't pin proxy invocations. Clients fire these keepalive
// and never await them, so the cap is invisible to users.
export const maxDuration = 10;

const handler = createRouteHandler(apiUrl ? { apiUrl } : undefined);

const UNSUBSCRIBE_LINK = /((?:\/|%2F)unsubscribe(?:\?|%3F))[^"\\\s]*/gi;

export const GET = handler.GET;

export async function POST(request: NextRequest) {
	const body = await request.text();
	return handler.POST(
		new NextRequest(request.url, {
			method: "POST",
			headers: request.headers,
			body: withoutGiftSecrets(body).replace(UNSUBSCRIBE_LINK, "$1hidden"),
		}),
	);
}
