import "server-only";
import { createHmac, timingSafeEqual } from "node:crypto";

export function verifyCapWebhook(
	rawBody: string,
	signatureHeader: string | null,
	secret: string,
) {
	const parts = Object.fromEntries(
		(signatureHeader ?? "").split(",").map((part) => {
			const at = part.indexOf("=");
			return [part.slice(0, at), part.slice(at + 1)];
		}),
	);
	const timestamp = Number(parts.t);
	if (!Number.isInteger(timestamp) || !parts.v1) return false;
	if (Math.abs(Date.now() / 1000 - timestamp) > 300) return false;
	const expected = createHmac("sha256", secret)
		.update(`${parts.t}.${rawBody}`)
		.digest();
	const received = Buffer.from(parts.v1, "hex");
	return (
		received.length === expected.length && timingSafeEqual(received, expected)
	);
}
