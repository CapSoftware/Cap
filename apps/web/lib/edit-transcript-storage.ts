import "server-only";

import {
	createCipheriv,
	createDecipheriv,
	createHmac,
	randomBytes,
} from "node:crypto";
import { type ServerSecret, serverSecrets } from "@cap/database/server-secrets";
import type { VideoEditSpec } from "@cap/database/types";
import { Effect, Option } from "effect";
import { parseTranscriptVTT } from "@/app/s/[videoId]/_components/utils/parse-transcript-vtt";
import {
	applyCaptionCorrections,
	getEditTranscriptObjectKey,
	parseEditTranscript,
	serializeEditTranscript,
} from "@/lib/edit-transcript";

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

const parseCaptionCues = (vtt: string) =>
	parseTranscriptVTT(vtt).map((cue) => ({
		startMs: Math.round(cue.startTime * 1000),
		endMs: Math.round(cue.endTime * 1000),
		text: cue.text,
	}));

function correctEditTranscriptObject(
	value: string,
	video: { ownerId: string; id: string },
	editSpec: VideoEditSpec | null,
	previousVtt: string,
	nextVtt: string,
) {
	const decrypted = decryptEditTranscriptObject(value, video.ownerId, video.id);
	const transcript = decrypted ? parseEditTranscript(decrypted) : null;
	if (!transcript) return null;
	const corrected = applyCaptionCorrections(
		transcript,
		editSpec,
		parseCaptionCues(previousVtt),
		parseCaptionCues(nextVtt),
	);
	if (corrected === transcript) return null;
	return encryptEditTranscriptObject(
		serializeEditTranscript(corrected),
		video.ownerId,
		video.id,
	);
}

type CaptionBucket<E, R> = {
	getObject: (key: string) => Effect.Effect<Option.Option<string>, E, R>;
	putObject: (
		key: string,
		body: string,
		fields: { contentType: string },
	) => Effect.Effect<unknown, E, R>;
};

export const saveCorrectedCaptions = <E, R>(
	bucket: CaptionBucket<E, R>,
	video: { ownerId: string; id: string },
	editSpec: VideoEditSpec | null,
	previousVtt: string,
	nextVtt: string,
) =>
	Effect.gen(function* () {
		const wordsKey = getEditTranscriptObjectKey(video.ownerId, video.id);
		const words = Option.getOrNull(yield* bucket.getObject(wordsKey));
		const correctedWords =
			words &&
			correctEditTranscriptObject(words, video, editSpec, previousVtt, nextVtt);
		const putWords = (value: string) =>
			bucket.putObject(wordsKey, value, {
				contentType: "application/octet-stream",
			});

		const putVtt = (value: string) =>
			bucket.putObject(
				`${video.ownerId}/${video.id}/transcription.vtt`,
				value,
				{ contentType: "text/vtt" },
			);

		yield* Effect.gen(function* () {
			if (correctedWords) yield* putWords(correctedWords);
			yield* putVtt(nextVtt);
		}).pipe(
			// Google Drive can store a file and still report an error, so put both back.
			Effect.tapError(() =>
				Effect.gen(function* () {
					if (words && correctedWords) yield* Effect.ignore(putWords(words));
					yield* Effect.ignore(putVtt(previousVtt));
				}),
			),
		);
	});
