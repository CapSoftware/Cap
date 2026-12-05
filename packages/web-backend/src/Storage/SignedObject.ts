import { createHmac, timingSafeEqual } from "node:crypto";
import {
	type ServerSecret,
	serverSecrets,
} from "@cap/database/server-secrets";

type StorageObjectTokenPayload = {
	videoId: string;
	key: string;
	expiresAt: number;
	internal?: boolean;
};

const encode = (value: unknown) =>
	Buffer.from(JSON.stringify(value), "utf8").toString("base64url");

const sign = (
	payload: string,
	key: ServerSecret = serverSecrets("storage-object-token").sign,
) => createHmac("sha256", key).update(payload).digest("base64url");

const hasValidSignature = (payload: string, signature: string) => {
	const signatureBuffer = Buffer.from(signature);
	return serverSecrets("storage-object-token").verify.some((key) => {
		const expectedBuffer = Buffer.from(sign(payload, key));
		return (
			signatureBuffer.length === expectedBuffer.length &&
			timingSafeEqual(signatureBuffer, expectedBuffer)
		);
	});
};

export function createStorageObjectToken(
	payload: Omit<StorageObjectTokenPayload, "expiresAt">,
	ttlSeconds = 3600,
) {
	const encodedPayload = encode({
		...payload,
		expiresAt: Date.now() + ttlSeconds * 1000,
	});
	return `${encodedPayload}.${sign(encodedPayload)}`;
}

export function verifyStorageObjectToken(token: string) {
	const [encodedPayload, signature] = token.split(".");
	if (!encodedPayload || !signature) return null;
	if (!hasValidSignature(encodedPayload, signature)) return null;

	let payload: StorageObjectTokenPayload;
	try {
		payload = JSON.parse(
			Buffer.from(encodedPayload, "base64url").toString("utf8"),
		) as StorageObjectTokenPayload;
	} catch {
		return null;
	}

	if (payload.expiresAt < Date.now()) return null;
	return payload;
}
