import { after } from "next/server";
import { handleCapEvent } from "@/lib/video-events";
import { type CapEvent, verifyCapSignature } from "@/lib/webhook";

const MAX_BODY_BYTES = 1_000_000;

export async function POST(request: Request) {
	const secret = process.env.CAP_WEBHOOK_SECRET;
	if (!secret) {
		console.error("CAP_WEBHOOK_SECRET is not set");
		return new Response(null, { status: 500 });
	}

	if (Number(request.headers.get("content-length") ?? 0) > MAX_BODY_BYTES) {
		return new Response(null, { status: 413 });
	}
	const rawBody = await readBody(request, MAX_BODY_BYTES);
	if (rawBody === null) {
		return new Response(null, { status: 413 });
	}

	if (
		!verifyCapSignature(rawBody, request.headers.get("cap-signature"), secret)
	) {
		return new Response(null, { status: 400 });
	}

	const event = JSON.parse(rawBody) as CapEvent;
	after(() => handleCapEvent(event));
	return new Response(null, { status: 200 });
}

// Reads the raw body and stops as soon as it passes the limit, so a request
// without a Content-Length header can't make the server buffer more.
async function readBody(request: Request, limit: number) {
	if (!request.body) return "";
	const reader = request.body.getReader();
	const chunks: Uint8Array[] = [];
	let size = 0;
	for (;;) {
		const { done, value } = await reader.read();
		if (done) break;
		size += value.byteLength;
		if (size > limit) {
			await reader.cancel();
			return null;
		}
		chunks.push(value);
	}
	return Buffer.concat(chunks).toString("utf8");
}
