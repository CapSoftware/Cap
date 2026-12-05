import "server-only";

import {
	createCipheriv,
	createDecipheriv,
	createHmac,
	randomBytes,
} from "node:crypto";
import {
	type ServerSecret,
	serverSecrets,
} from "@cap/database/server-secrets";

const FORMAT_VERSION = "cap-edit-transcript-v1";
const IV_BYTES = 12;
const AUTH_TAG_BYTES = 16;

function getEncryptionKey(secret: ServerSecret) {
	return createHmac("sha256", secret).update(FORMAT_VERSION).digest();
}

function getAdditionalData(ownerId: string, videoId: string) {
	return Buffer.from(`${FORMAT_VERSION}:${ownerId}:${videoId}`);
}

export function encryptEditTranscriptObject(
	value: string,
	ownerId: string,
	videoId: string,
) {
	const iv = randomBytes(IV_BYTES);
	const cipher = createCipheriv(
		"aes-256-gcm",
		getEncryptionKey(serverSecrets("edit-transcript").sign),
		iv,
	);
	cipher.setAAD(getAdditionalData(ownerId, videoId));
	const ciphertext = Buffer.concat([
		cipher.update(value, "utf8"),
		cipher.final(),
	]);

	return [
		FORMAT_VERSION,
		iv.toString("base64url"),
		cipher.getAuthTag().toString("base64url"),
		ciphertext.toString("base64url"),
	].join(".");
}

export function decryptEditTranscriptObject(
	value: string,
	ownerId: string,
	videoId: string,
) {
	const [version, encodedIv, encodedTag, encodedCiphertext, extra] =
		value.split(".");
	if (
		version !== FORMAT_VERSION ||
		!encodedIv ||
		!encodedTag ||
		!encodedCiphertext ||
		extra !== undefined
	) {
		return null;
	}

	const iv = Buffer.from(encodedIv, "base64url");
	const authTag = Buffer.from(encodedTag, "base64url");
	if (iv.length !== IV_BYTES || authTag.length !== AUTH_TAG_BYTES) {
		return null;
	}
	const ciphertext = Buffer.from(encodedCiphertext, "base64url");
	const decryptWith = (secret: ServerSecret) => {
		try {
			const decipher = createDecipheriv(
				"aes-256-gcm",
				getEncryptionKey(secret),
				iv,
			);
			decipher.setAAD(getAdditionalData(ownerId, videoId));
			decipher.setAuthTag(authTag);
			return Buffer.concat([
				decipher.update(ciphertext),
				decipher.final(),
			]).toString("utf8");
		} catch {
			return null;
		}
	};

	for (const secret of serverSecrets("edit-transcript").verify) {
		const value = decryptWith(secret);
		if (value !== null) return value;
	}
	return null;
}
