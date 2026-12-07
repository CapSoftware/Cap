import { after } from "next/server";
import { startCaptions } from "@/lib/cap";
import { verifyCapWebhook } from "@/lib/verify-webhook";

type CapEvent = {
	id: string;
	type: string;
	data: { id: string; name: string; errorReason: string | null };
};

export async function POST(request: Request) {
	const secret = process.env.CAP_WEBHOOK_SECRET;
	if (!secret) {
		return Response.json(
			{ error: "Set CAP_WEBHOOK_SECRET to the endpoint's signing secret." },
			{ status: 500 },
		);
	}
	const rawBody = await request.text();
	if (rawBody.length > 1_000_000) return new Response(null, { status: 413 });
	if (
		!verifyCapWebhook(rawBody, request.headers.get("cap-signature"), secret)
	) {
		return new Response(null, { status: 400 });
	}

	const event = JSON.parse(rawBody) as CapEvent;
	if (event.type === "video.ready") {
		console.log(`Video ready: ${event.data.id} ${event.data.name}`);
		after(() =>
			startCaptions(event.data.id).catch((error: unknown) =>
				console.error(`Captions for ${event.data.id} did not start`, error),
			),
		);
	} else if (event.type === "video.errored") {
		console.error(`Video failed: ${event.data.id} ${event.data.errorReason}`);
	}
	return new Response(null, { status: 200 });
}
