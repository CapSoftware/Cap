"use server";

import { db } from "@cap/database";
import { videos } from "@cap/database/schema";
import { provideOptionalAuth, Storage, VideosPolicy } from "@cap/web-backend";
import { Policy, type Video } from "@cap/web-domain";
import { generateText } from "ai";
import { eq } from "drizzle-orm";
import { Effect, Exit, Option, Schedule } from "effect";
import { isAiConfigured } from "@/lib/ai/provider";
import { runWithAiProviders } from "@/lib/ai/run";
import { hasCurrentCaptions } from "@/lib/current-captions";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import * as EffectRuntime from "@/lib/server";
import { runPromise } from "@/lib/server";
import { decodeStorageVideo } from "@/lib/video-storage";
import {
	type LanguageCode,
	SUPPORTED_LANGUAGES,
} from "./translation-languages";
import {
	isCompleteTranslation,
	joinTranslationChunks,
	readCachedTranslation,
	sourceDigest,
	splitTranslationChunks,
	withSourceFingerprint,
} from "./translation-vtt";

interface TranslateResult {
	success: boolean;
	translatedVtt?: string;
	message: string;
	inProgress?: boolean;
	rateLimited?: boolean;
}

export async function translateTranscript(
	videoId: Video.VideoId,
	targetLanguage: LanguageCode,
): Promise<TranslateResult> {
	if (!videoId || !targetLanguage) {
		return {
			success: false,
			message: "Missing required parameters",
		};
	}

	if (!SUPPORTED_LANGUAGES[targetLanguage]) {
		return {
			success: false,
			message: "Unsupported language",
		};
	}

	if (!isAiConfigured()) {
		return {
			success: false,
			message: "Translation service not configured",
		};
	}

	if (await isRateLimited(RATE_LIMIT_IDS.TRANSLATE_TRANSCRIPT)) {
		return { success: false, rateLimited: true, message: "Too many requests" };
	}

	const exit = await Effect.gen(function* () {
		const videosPolicy = yield* VideosPolicy;

		return yield* Effect.promise(() =>
			db().select({ video: videos }).from(videos).where(eq(videos.id, videoId)),
		).pipe(Policy.withPublicPolicy(videosPolicy.canView(videoId)));
	}).pipe(provideOptionalAuth, EffectRuntime.runPromiseExit);

	if (Exit.isFailure(exit)) {
		return { success: false, message: "Video not found" };
	}

	const query = exit.value;

	if (query.length === 0 || !query[0]?.video) {
		return { success: false, message: "Video not found" };
	}

	const { video } = query[0];

	const storedVideo = decodeStorageVideo(video);
	const [bucket] =
		await Storage.getAccessForVideo(storedVideo).pipe(runPromise);

	const captionsKey = `${video.ownerId}/${videoId}/transcription.vtt`;
	const originalVtt = (await hasCurrentCaptions(
		storedVideo,
		captionsKey,
		bucket.headObject,
	).pipe(runPromise))
		? await bucket.getObject(captionsKey).pipe(runPromise)
		: Option.none<string>();

	if (Option.isNone(originalVtt)) {
		return { success: false, message: "Original transcript not found" };
	}

	const digest = sourceDigest(originalVtt.value);
	const { outputKey } = storedVideo.source;
	// Unchanged captions share work across video edits, but a new output can
	// retry a failure from the previous edit.
	const retryDigest = outputKey
		? sourceDigest(`${digest}:${outputKey}`)
		: digest;
	const pairKey = `${videoId}:${targetLanguage}:${digest}`;
	const running = translationsInFlight.get(pairKey);
	if (running) {
		const result = await waitForRunningTranslation(running.promise);
		if (
			result.success ||
			result.inProgress ||
			running.retryDigest === retryDigest
		)
			return result;
		if (translationsInFlight.has(pairKey)) return TRANSLATION_IN_PROGRESS;
	}

	const statusPrefix = `${video.ownerId}/${videoId}/translation-status/${targetLanguage}`;
	const translation = translateOnce({
		bucket,
		digest,
		retryDigest,
		source: originalVtt.value,
		targetLanguage,
		translatedKey: `${video.ownerId}/${videoId}/transcription.${targetLanguage}.vtt`,
		attemptKey: `${statusPrefix}.${digest.slice(0, 16)}.json`,
		failureKey: `${statusPrefix}.${retryDigest.slice(0, 16)}.json.failed`,
	}).finally(() => translationsInFlight.delete(pairKey));
	translationsInFlight.set(pairKey, { promise: translation, retryDigest });
	return translation;
}

type VideoBucket = Effect.Effect.Success<
	ReturnType<typeof Storage.getAccessForVideo>
>[0];

interface PairTranslation {
	bucket: VideoBucket;
	digest: string;
	retryDigest: string;
	failureKey: string;
	source: string;
	targetLanguage: LanguageCode;
	translatedKey: string;
	attemptKey: string;
}

interface TranslationAttempt {
	state: "pending" | "failed";
	source: string;
	at: number;
	failures?: Record<string, number>;
}

type TranslationClaim =
	| {
			kind: "owned";
			eTag: string | undefined;
			failures: Record<string, number>;
	  }
	| { kind: "untracked" }
	| { kind: "busy" }
	| { kind: "failed"; at: number };

// The owner renews its pending marker after every chunk, so the lease only has
// to outlast one chunk's model calls; an older marker belongs to a stopped pass.
const PENDING_TRANSLATION_LEASE_MS = 5 * 60 * 1000;
const FAILED_TRANSLATION_RETRY_MS = 10 * 60 * 1000;
// A request that finds another pass running waits briefly and then hands back
// to the share page, which asks again until the translation is stored.
const TRANSLATION_WAIT_MS = 20 * 1000;
const TRANSLATION_WAIT_POLL_MS = 5 * 1000;

const TRANSLATION_FAILED: TranslateResult = {
	success: false,
	message: "Translation failed",
};

const TRANSLATION_IN_PROGRESS: TranslateResult = {
	success: false,
	inProgress: true,
	message: "Translation in progress",
};

const translationsInFlight = new Map<
	string,
	{ promise: Promise<TranslateResult>; retryDigest: string }
>();
const recentTranslationFailures = new Map<string, number>();

function hasRecentFailure(key: string) {
	const failedAt = recentTranslationFailures.get(key);
	return (
		failedAt !== undefined &&
		Date.now() - failedAt < FAILED_TRANSLATION_RETRY_MS
	);
}

function recordFailure(failureKey: string, failedAt: number) {
	for (const [key, value] of recentTranslationFailures) {
		if (Date.now() - value >= FAILED_TRANSLATION_RETRY_MS) {
			recentTranslationFailures.delete(key);
		}
	}
	recentTranslationFailures.set(failureKey, failedAt);
}

async function readStoredTranslation(translation: PairTranslation) {
	try {
		const existing = await translation.bucket
			.getObject(translation.translatedKey)
			.pipe(runPromise);
		return Option.isSome(existing)
			? readCachedTranslation(translation.source, existing.value)
			: null;
	} catch (e) {
		console.debug("[translateTranscript] No cached translation found:", e);
		return null;
	}
}

function parseAttempt(body: string): TranslationAttempt | null {
	try {
		const value = JSON.parse(body) as Partial<TranslationAttempt>;
		if (
			(value.state === "pending" || value.state === "failed") &&
			typeof value.source === "string" &&
			typeof value.at === "number"
		) {
			const failures = Object.fromEntries(
				Object.entries(value.failures ?? {}).filter(
					([, at]) =>
						typeof at === "number" &&
						Date.now() - at < FAILED_TRANSLATION_RETRY_MS,
				),
			);
			return {
				state: value.state,
				source: value.source,
				at: value.at,
				failures,
			};
		}
	} catch {}
	return null;
}

function attemptBody(
	translation: PairTranslation,
	state: TranslationAttempt["state"],
	failures?: Record<string, number>,
) {
	const attempt: TranslationAttempt = {
		state,
		failures,
		source: state === "failed" ? translation.retryDigest : translation.digest,
		at: Date.now(),
	};
	return JSON.stringify(attempt);
}

function errorStatus(error: unknown) {
	const pending = [error];
	for (let index = 0; index < pending.length && index < 16; index++) {
		const value = pending[index];
		if (typeof value !== "object" || value === null) continue;
		const record = value as Record<string, unknown>;
		const status = (record.$metadata as { httpStatusCode?: unknown } | null)
			?.httpStatusCode;
		if (typeof status === "number") return status;
		pending.push(record.cause, record.error);
	}
	return undefined;
}

function isClaimConflict(error: unknown) {
	const status = errorStatus(error);
	return status === 412 || status === 409;
}

async function claimTranslation(
	translation: PairTranslation,
): Promise<TranslationClaim> {
	const unclaimed: TranslationClaim = { kind: "untracked" };
	const { bucket } = translation;
	if (bucket.provider !== "s3") return unclaimed;

	try {
		const current = await bucket
			.getObjectWithETag(translation.attemptKey)
			.pipe(runPromise);
		const attempt = Option.isSome(current)
			? parseAttempt(current.value.body)
			: null;
		// The pending lease is shared across edits. Carry each edit's original
		// failure time through takeovers and renewals until its cooldown expires.
		const failures = attempt?.failures ?? {};
		if (
			attempt?.state === "failed" &&
			Date.now() - attempt.at < FAILED_TRANSLATION_RETRY_MS
		) {
			failures[attempt.source] = attempt.at;
		}
		if (
			attempt?.state === "pending" &&
			attempt.source === translation.digest &&
			Date.now() - attempt.at < PENDING_TRANSLATION_LEASE_MS
		) {
			return { kind: "busy" };
		}
		const failedAt = failures[translation.retryDigest];
		if (failedAt !== undefined) return { kind: "failed", at: failedAt };
		if (Option.isSome(current) && !current.value.eTag) return unclaimed;
		const failure = await fallbackFailure(translation);
		if (failure) return { kind: "failed", at: failure.at };

		const written = await bucket
			.putObjectWithETag(
				translation.attemptKey,
				attemptBody(translation, "pending", failures),
				{
					contentType: "application/json",
					...(Option.isSome(current)
						? { ifMatch: current.value.eTag }
						: { ifNoneMatch: "*" }),
				},
			)
			.pipe(runPromise);
		return { kind: "owned", eTag: written.ETag, failures };
	} catch (error) {
		if (isClaimConflict(error)) return { kind: "busy" };
		console.warn("[translateTranscript] Could not claim translation:", error);
		return unclaimed;
	}
}

async function fallbackFailure(translation: PairTranslation) {
	try {
		const stored = await translation.bucket
			.getObject(translation.failureKey)
			.pipe(runPromise);
		const failure = Option.isSome(stored) ? parseAttempt(stored.value) : null;
		if (failure?.state !== "failed") return null;
		if (
			failure.source === translation.retryDigest &&
			Date.now() - failure.at < FAILED_TRANSLATION_RETRY_MS
		)
			return failure;
		return null;
	} catch {
		return null;
	}
}

async function updateClaim(
	translation: PairTranslation,
	claim: TranslationClaim,
	state: TranslationAttempt["state"],
) {
	const { bucket } = translation;
	if (claim.kind === "owned" && claim.eTag && bucket.provider === "s3") {
		try {
			const written = await bucket
				.putObjectWithETag(
					translation.attemptKey,
					attemptBody(translation, state, claim.failures),
					{ contentType: "application/json", ifMatch: claim.eTag },
				)
				.pipe(runPromise);
			claim.eTag = written.ETag;
			return;
		} catch (error) {
			if (isClaimConflict(error)) return;
			console.warn("[translateTranscript] Could not update claim:", error);
		}
	}
	if (state !== "failed") return;
	try {
		await bucket
			.putObject(translation.failureKey, attemptBody(translation, state), {
				contentType: "application/json",
			})
			.pipe(runPromise);
	} catch (error) {
		console.warn("[translateTranscript] Could not persist cooldown:", error);
	}
}

async function releaseClaim(
	translation: PairTranslation,
	claim: TranslationClaim,
) {
	if (claim.kind !== "owned") return;
	try {
		await translation.bucket
			.deleteObject(translation.attemptKey)
			.pipe(runPromise);
	} catch (error) {
		console.warn("[translateTranscript] Could not release claim:", error);
	}
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function waitForRunningTranslation(
	running: Promise<TranslateResult>,
): Promise<TranslateResult> {
	let timer: ReturnType<typeof setTimeout> | undefined;
	const waitLimit = new Promise<TranslateResult>((resolve) => {
		timer = setTimeout(
			() => resolve(TRANSLATION_IN_PROGRESS),
			TRANSLATION_WAIT_MS,
		);
	});
	try {
		return await Promise.race([running, waitLimit]);
	} finally {
		clearTimeout(timer);
	}
}

async function translateOnce(
	translation: PairTranslation,
): Promise<TranslateResult> {
	const startedAt = Date.now();
	for (let round = 0; ; round++) {
		if (round > 0) await sleep(TRANSLATION_WAIT_POLL_MS);

		const stored = await readStoredTranslation(translation);
		if (stored) {
			return {
				success: true,
				translatedVtt: stored,
				message: "Retrieved cached translation",
			};
		}

		if (hasRecentFailure(translation.failureKey)) return TRANSLATION_FAILED;

		const claim = await claimTranslation(translation);
		const failure =
			claim.kind === "failed"
				? claim
				: claim.kind === "untracked" ||
						(claim.kind === "busy" &&
							Date.now() - startedAt >= TRANSLATION_WAIT_MS)
					? await fallbackFailure(translation)
					: null;
		if (failure) {
			const storedAfterFailure = await readStoredTranslation(translation);
			if (storedAfterFailure)
				return {
					success: true,
					translatedVtt: storedAfterFailure,
					message: "Retrieved cached translation",
				};
			recordFailure(translation.failureKey, failure.at);
			return TRANSLATION_FAILED;
		}
		if (claim.kind === "owned") {
			const storedAfterClaim = await readStoredTranslation(translation);
			if (storedAfterClaim) {
				await releaseClaim(translation, claim);
				return {
					success: true,
					translatedVtt: storedAfterClaim,
					message: "Retrieved cached translation",
				};
			}
		}
		if (claim.kind === "owned" || claim.kind === "untracked") {
			return runTranslation(translation, claim);
		}
		if (Date.now() - startedAt >= TRANSLATION_WAIT_MS) {
			return TRANSLATION_IN_PROGRESS;
		}
	}
}

async function cacheTranslation(
	translation: PairTranslation,
	cacheBody: string,
) {
	try {
		await translation.bucket
			.putObject(translation.translatedKey, cacheBody, {
				contentType: "text/vtt",
			})
			.pipe(
				Effect.retry({
					times: 2,
					schedule: Schedule.exponential("100 millis"),
				}),
				runPromise,
			);
		return true;
	} catch (error) {
		console.error("[translateTranscript] Failed to cache translation:", error);
		return false;
	}
}

async function runTranslation(
	translation: PairTranslation,
	claim: TranslationClaim,
): Promise<TranslateResult> {
	const translatedVtt = await translateVttContent(
		translation.source,
		translation.targetLanguage,
		() => updateClaim(translation, claim, "pending"),
	);

	if (!translatedVtt) {
		recordFailure(translation.failureKey, Date.now());
		await updateClaim(translation, claim, "failed");
		return TRANSLATION_FAILED;
	}

	const cacheBody = withSourceFingerprint(translation.source, translatedVtt);
	if (cacheBody && (await cacheTranslation(translation, cacheBody))) {
		await releaseClaim(translation, claim);
	} else {
		recordFailure(translation.failureKey, Date.now());
		await updateClaim(translation, claim, "failed");
	}

	return {
		success: true,
		translatedVtt,
		message: "Translation completed",
	};
}

async function translateVttContent(
	vttContent: string,
	targetLanguage: LanguageCode,
	onChunkTranslated: () => Promise<void>,
): Promise<string | null> {
	const targetLanguageName = SUPPORTED_LANGUAGES[targetLanguage];
	const chunks = splitTranslationChunks(vttContent);
	if (!chunks) return null;

	const translations: string[] = [];
	for (const chunk of chunks) {
		const prompt = `Translate the following WebVTT subtitle file to ${targetLanguageName}.

IMPORTANT RULES:
1. Keep the "WEBVTT" header exactly as is
2. Keep all timestamp lines exactly as they are (e.g., "00:00:01.234 --> 00:00:03.456")
3. Keep all cue numbers exactly as they are
4. Only translate the actual text content on each line
5. Preserve all newlines and formatting
6. Do not add any explanations or comments
7. Return ONLY the translated VTT content

VTT content to translate:

${chunk}`;

		try {
			const translatedChunk = await runWithAiProviders(
				"generation",
				async (selection) => {
					const response = await generateText({
						model: selection.model(),
						prompt,
						maxOutputTokens: 8000,
						...(selection.supportsTemperature ? { temperature: 0.3 } : {}),
					});

					if (
						response.finishReason === "length" ||
						!isCompleteTranslation(chunk, response.text)
					) {
						throw new Error("translation response has missing or changed cues");
					}

					return response.text.trim();
				},
			);
			translations.push(translatedChunk);
			if (translations.length < chunks.length) await onChunkTranslated();
		} catch (error) {
			console.error("[translateVttContent] Translation error:", error);
			return null;
		}
	}

	return joinTranslationChunks(vttContent, chunks, translations);
}
