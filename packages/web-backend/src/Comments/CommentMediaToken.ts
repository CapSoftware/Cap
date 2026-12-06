import { createHmac, timingSafeEqual } from "node:crypto";
import { type ServerSecret, serverSecrets } from "@cap/database/server-secrets";

export type CommentMediaUploadClaims = {
	userId: string;
	videoId: string;
	commentId: string;
	key: string;
	thumbnailKey: string | null;
	contentType: string;
	kind: "video" | "audio";
	size?: number;
	thumbnailSize?: number;
	expiresAt: number;
};

// Domain separator so an upload capability can never be replayed as a
// storage-object read token (or vice versa) — both are HMACs under
// NEXTAUTH_SECRET.
const DOMAIN = "comment-media:";

const encode = (value: unknown) =>
	Buffer.from(JSON.stringify(value), "utf8").toString("base64url");

const sign = (
	payload: string,
	key: ServerSecret = serverSecrets("comment-media-token").sign,
) =>
	createHmac("sha256", key)
		.update(DOMAIN + payload)
		.digest("base64url");

const hasValidSignature = (payload: string, signature: string) => {
	const signatureBuffer = Buffer.from(signature);
	return serverSecrets("comment-media-token").verify.some((key) => {
		const expectedBuffer = Buffer.from(sign(payload, key));
		return (
			signatureBuffer.length === expectedBuffer.length &&
			timingSafeEqual(signatureBuffer, expectedBuffer)
		);
	});
};

export function createCommentMediaUploadToken(
	claims: Omit<CommentMediaUploadClaims, "expiresAt">,
	ttlSeconds = 6 * 60 * 60,
) {
	const encodedPayload = encode({
		...claims,
		expiresAt: Date.now() + ttlSeconds * 1000,
	});
	return `${encodedPayload}.${sign(encodedPayload)}`;
}

export function verifyCommentMediaUploadToken(
	token: string,
): CommentMediaUploadClaims | null {
	const [encodedPayload, signature] = token.split(".");
	if (!encodedPayload || !signature) return null;
	if (!hasValidSignature(encodedPayload, signature)) return null;

	let claims: CommentMediaUploadClaims;
	try {
		claims = JSON.parse(
			Buffer.from(encodedPayload, "base64url").toString("utf8"),
		) as CommentMediaUploadClaims;
	} catch {
		return null;
	}

	if (
		typeof claims.userId !== "string" ||
		typeof claims.videoId !== "string" ||
		typeof claims.commentId !== "string" ||
		typeof claims.key !== "string" ||
		typeof claims.contentType !== "string" ||
		(claims.kind !== "video" && claims.kind !== "audio") ||
		typeof claims.expiresAt !== "number"
	)
		return null;

	if (claims.expiresAt < Date.now()) return null;
	return claims;
}
