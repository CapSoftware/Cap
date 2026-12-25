import "server-only";
import { createHmac, timingSafeEqual } from "node:crypto";

const TOLERANCE_SECONDS = 300;

export type CapEvent = {
	id: string;
	type: string;
	createdAt: string;
	test?: boolean;
	data: unknown;
};

export function verifyCapSignature(
	rawBody: string,
	signatureHeader: string | null,
	secret: string,
	nowSeconds = Date.now() / 1000,
) {
	const parts = new Map<string, string>();
	for (const part of (signatureHeader ?? "").split(",")) {
		const separator = part.indexOf("=");
		if (separator > 0) {
			parts.set(
				part.slice(0, separator).trim(),
				part.slice(separator + 1).trim(),
			);
		}
	}
	const timestamp = parts.get("t");
	const signature = parts.get("v1");
	if (!timestamp || !signature || !/^\d+$/.test(timestamp)) return false;
	if (Math.abs(nowSeconds - Number(timestamp)) > TOLERANCE_SECONDS) {
		return false;
	}
	if (!/^[0-9a-f]{64}$/i.test(signature)) return false;

	const expected = createHmac("sha256", secret)
		.update(`${timestamp}.${rawBody}`)
		.digest();
	return timingSafeEqual(Buffer.from(signature, "hex"), expected);
}
