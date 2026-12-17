import { serverEnv } from "@cap/env";

export const dynamic = "force-dynamic";

export function GET() {
	const token = serverEnv().OPENAI_APPS_CHALLENGE?.trim();
	if (!token) return new Response("Not found", { status: 404 });
	return new Response(token, {
		headers: {
			"Content-Type": "text/plain; charset=utf-8",
			"Cache-Control": "no-store",
		},
	});
}
