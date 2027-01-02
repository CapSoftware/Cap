import "server-only";

import {
	createCipheriv,
	createDecipheriv,
	createHmac,
	randomBytes,
} from "node:crypto";
import { derivedServerSecret } from "@cap/database/server-secrets";
import {
	type TranscriptSearchDocument,
	transcriptSearchWords,
} from "@/lib/transcript-search";

const FORMAT_VERSION = "cap-transcript-search-v1";
const IV_BYTES = 12;
const AUTH_TAG_BYTES = 16;
const TOKEN_LENGTH = 8;

const organizationKey = (purpose: string, organizationId: string) =>
	createHmac("sha256", derivedServerSecret("transcript-search"))
		.update(`${FORMAT_VERSION}:${purpose}:${organizationId}`)
		.digest();

const additionalData = (organizationId: string, videoId: string) =>
	Buffer.from(`${FORMAT_VERSION}:${organizationId}:${videoId}`);

export function transcriptSearchTokens(
	organizationId: string,
	words: Iterable<string>,
) {
	const key = organizationKey("tokens", organizationId);
	return [...new Set(words)].map((word) =>
		createHmac("sha256", key).update(word).digest("hex").slice(0, TOKEN_LENGTH),
	);
}

export function transcriptSearchTokenColumn(
	organizationId: string,
	content: string,
) {
	const tokens = transcriptSearchTokens(
		organizationId,
		transcriptSearchWords(content),
	).sort();
	return ` ${tokens.join(" ")} `;
}

export function sealTranscriptSearchDocument(
	document: TranscriptSearchDocument,
	organizationId: string,
	videoId: string,
) {
	const iv = randomBytes(IV_BYTES);
	const cipher = createCipheriv(
		"aes-256-gcm",
		organizationKey("seal", organizationId),
		iv,
	);
	cipher.setAAD(additionalData(organizationId, videoId));
	const ciphertext = Buffer.concat([
		cipher.update(JSON.stringify(document), "utf8"),
		cipher.final(),
	]);

	return [
		FORMAT_VERSION,
		iv.toString("base64url"),
		cipher.getAuthTag().toString("base64url"),
		ciphertext.toString("base64url"),
	].join(".");
}

export function openTranscriptSearchDocument(
	sealed: string,
	organizationId: string,
	videoId: string,
): TranscriptSearchDocument | null {
	const [version, encodedIv, encodedTag, encodedCiphertext, extra] =
		sealed.split(".");
	if (
		version !== FORMAT_VERSION ||
		!encodedIv ||
		!encodedTag ||
		!encodedCiphertext ||
		extra !== undefined
	)
		return null;

	const iv = Buffer.from(encodedIv, "base64url");
	const tag = Buffer.from(encodedTag, "base64url");
	if (iv.length !== IV_BYTES || tag.length !== AUTH_TAG_BYTES) return null;

	try {
		const decipher = createDecipheriv(
			"aes-256-gcm",
			organizationKey("seal", organizationId),
			iv,
		);
		decipher.setAAD(additionalData(organizationId, videoId));
		decipher.setAuthTag(tag);
		const plaintext = Buffer.concat([
			decipher.update(Buffer.from(encodedCiphertext, "base64url")),
			decipher.final(),
		]).toString("utf8");
		const parsed = JSON.parse(plaintext) as TranscriptSearchDocument;
		return typeof parsed.content === "string" &&
			Array.isArray(parsed.cues?.offsets) &&
			Array.isArray(parsed.cues?.starts)
			? parsed
			: null;
	} catch {
		return null;
	}
}
