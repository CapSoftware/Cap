"use server";

import { db } from "@cap/database";
import { videoProcessingJobs, videos } from "@cap/database/schema";
import { provideOptionalAuth, Storage, VideosPolicy } from "@cap/web-backend";
import { Policy, Video } from "@cap/web-domain";
import { generateText } from "ai";
import { eq } from "drizzle-orm";
import { Effect, Exit, Option } from "effect";
import { isAiConfigured } from "@/lib/ai/provider";
import { runWithAiProviders } from "@/lib/ai/run";
import {
	getCaptionReuploadKey,
	hasCurrentCaptions,
} from "@/lib/current-captions";
import { isRateLimited, RATE_LIMIT_IDS } from "@/lib/rate-limit";
import * as EffectRuntime from "@/lib/server";
import { runPromise } from "@/lib/server";
import { isStorageObjectNotFound } from "@/lib/storage-not-found";
import { decodeStorageVideo } from "@/lib/video-storage";
import {
	isLanguageCode,
	type LanguageCode,
	SUPPORTED_LANGUAGES,
} from "./translation-languages";
import {
	hasTranscriptCues,
	isCompleteTranslation,
	joinTranslationChunks,
	readCachedTranslation,
	readStandaloneTranslation,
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

// Drive can spend 30 seconds honoring Retry-After on each object.
const withRecordingReadTimeout = Effect.timeout("40 seconds");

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

	if (!isLanguageCode(targetLanguage)) {
		return {
			success: false,
			message: "Unsupported language",
		};
	}

	if (await isRateLimited(RATE_LIMIT_IDS.TRANSLATE_TRANSCRIPT)) {
		return { success: false, rateLimited: true, message: "Too many requests" };
	}

	const exit = await Effect.gen(function* () {
		const videosPolicy = yield* VideosPolicy;

		return yield* Effect.promise(() =>
			db()
				.select({
					video: videos,
					manifestSha256: videoProcessingJobs.manifestSha256,
				})
				.from(videos)
				.leftJoin(
					videoProcessingJobs,
					eq(videoProcessingJobs.videoId, videos.id),
				)
				.where(eq(videos.id, videoId)),
		).pipe(Policy.withPublicPolicy(videosPolicy.canView(videoId)));
	}).pipe(provideOptionalAuth, EffectRuntime.runPromiseExit);

	if (Exit.isFailure(exit)) {
		return { success: false, message: "Video not found" };
	}

	const query = exit.value;

	if (query.length === 0 || !query[0]?.video) {
		return { success: false, message: "Video not found" };
	}

	const { video, manifestSha256: jobManifest } = query[0];

	if (video.transcriptionStatus !== "COMPLETE") {
		return { success: false, message: "Transcript is not ready yet" };
	}

	const storedVideo = decodeStorageVideo(video);
	const [bucket] =
		await Storage.getAccessForVideo(storedVideo).pipe(runPromise);

	// The desktop client can replace the manifest before recording-complete updates the job.
	const liveSegments =
		video.source.type === "desktopSegments"
			? new Video.SegmentsSource({ videoId, ownerId: video.ownerId })
			: null;
	const readLiveManifest = liveSegments
		? bucket.getObject(liveSegments.getManifestKey()).pipe(
				Effect.retry({ times: 1 }),
				// Drive must finish releasing a refresh lease even if the caller stops waiting.
				Effect.disconnect,
				Effect.map((manifest) =>
					Option.isSome(manifest) ? sourceDigest(manifest.value) : null,
				),
			)
		: null;
	const initialManifest =
		!jobManifest && readLiveManifest
			? await EffectRuntime.runPromiseExit(
					readLiveManifest.pipe(withRecordingReadTimeout),
				)
			: Exit.succeed(jobManifest);
	if (Exit.isFailure(initialManifest)) {
		console.warn(
			"[translateTranscript] Failed to read the live manifest:",
			initialManifest.cause,
		);
		return TRANSLATION_FAILED;
	}
	const manifestSha256 = initialManifest.value;
	if (liveSegments && manifestSha256 === null) return TRANSLATION_FAILED;

	const readRecording = Effect.tryPromise(async () => {
		const [row] = await db()
			.select({
				video: {
					ownerId: videos.ownerId,
					bucket: videos.bucket,
					storageIntegrationId: videos.storageIntegrationId,
					transcriptionStatus: videos.transcriptionStatus,
					source: videos.source,
				},
				...(video.source.type === "desktopSegments" && {
					metadata: videos.metadata,
					manifestSha256: videoProcessingJobs.manifestSha256,
				}),
			})
			.from(videos)
			.leftJoin(videoProcessingJobs, eq(videoProcessingJobs.videoId, videos.id))
			.where(eq(videos.id, videoId));
		const current = row?.video;
		if (
			!current ||
			current.ownerId !== video.ownerId ||
			current.bucket !== video.bucket ||
			current.storageIntegrationId !== video.storageIntegrationId ||
			current.transcriptionStatus !== "COMPLETE" ||
			(video.source.type === "desktopSegments" &&
				row.manifestSha256 &&
				row.manifestSha256 !== manifestSha256)
		)
			return null;
		if (liveSegments && current.source.type !== "desktopSegments") {
			const receipt = row.metadata?.desktopRecordingUpload;
			if (
				current.source.type !== "desktopMP4" ||
				manifestSha256 === null ||
				receipt?.artifact.kind !== "segments" ||
				receipt.artifact.manifestSha256 !== manifestSha256 ||
				receipt.outputKey !== current.source.outputKey
			)
				return null;
		}
		return row;
	});

	const prefix = `${video.ownerId}/${videoId}/transcription`;
	const originalKey = `${prefix}.vtt`;
	const pollRecording = (waitingFor: "original" | "segments") =>
		Effect.gen(function* () {
			for (;;) {
				yield* Effect.sleep("2 seconds");
				const poll = yield* readRecording.pipe(
					Effect.tapError((error) =>
						Effect.logWarning("Failed to check recording publication", error),
					),
					Effect.option,
				);
				if (Option.isNone(poll)) continue;
				if (!poll.value) return "changed" as const;
				if (
					waitingFor === "segments" &&
					poll.value.video.source.type !== "desktopSegments"
				)
					return "published" as const;
			}
		});

	const originalMatches = bucket.getObject(originalKey).pipe(
		Effect.disconnect,
		withRecordingReadTimeout,
		Effect.map(
			(latest) => Option.getOrNull(latest) === Option.getOrNull(originalVtt),
		),
	);
	const matchesDriveOriginal = (checksum: string | null) => {
		if (checksum === null) return Option.isNone(originalVtt);
		if (Option.isNone(originalVtt)) return false;
		// Response.text() strips the optional WebVTT BOM, but Drive hashes the raw bytes.
		return (
			checksum === sourceDigest(originalVtt.value) ||
			checksum === sourceDigest(`\uFEFF${originalVtt.value}`)
		);
	};
	const confirmPublishedOriginal = Effect.gen(function* () {
		if (bucket.provider === "googleDrive") {
			const checksum = yield* bucket.headObject(originalKey).pipe(
				Effect.map((head) => head.RecordingContentSHA256),
				Effect.disconnect,
				withRecordingReadTimeout,
				Effect.catchAll((error) =>
					isStorageObjectNotFound(error)
						? Effect.succeed(null)
						: Effect.logWarning("Failed to read Drive checksum", error).pipe(
								Effect.as(undefined),
							),
				),
			);
			if (checksum !== undefined) return matchesDriveOriginal(checksum);
		}
		return yield* originalMatches;
	});

	const verifyLiveFiles = Effect.gen(function* () {
		if (!readLiveManifest || !liveSegments) return null;
		const manifest = yield* Effect.exit(
			readLiveManifest.pipe(withRecordingReadTimeout),
		);
		if (Exit.isFailure(manifest)) return manifest;
		if (manifest.value !== null && manifest.value !== manifestSha256)
			return "changed" as const;

		// A retry must refresh both checksums. Two independent requests can
		// return the pre-edit transcript and the post-edit manifest.
		if (bucket.provider === "googleDrive") {
			const manifestKey = liveSegments.getManifestKey();
			const checksums = yield* bucket
				.getObjectChecksums([manifestKey, originalKey])
				.pipe(
					Effect.catchAll((error) =>
						Effect.logWarning("Failed to read Drive checksums", error).pipe(
							Effect.as(undefined),
						),
					),
				);
			const [recording, original] = checksums ?? [];
			if (
				original !== undefined &&
				!matchesDriveOriginal(original?.sha256 ?? null)
			)
				return "changed" as const;
			if (recording && recording.sha256 !== manifestSha256)
				return "changed" as const;
			// A mismatch always proves a change. A match proves both files were
			// current when Drive listed them, unless a write overlapped the listing.
			if (recording?.settled && (original === null || original?.settled))
				return Exit.succeed(recording.sha256);
		}
		if (!(yield* originalMatches)) return "changed" as const;
		return yield* Effect.exit(readLiveManifest.pipe(withRecordingReadTimeout));
	});

	const verifySegments = Effect.gen(function* () {
		const original = yield* Effect.raceFirst(
			originalMatches,
			pollRecording("original"),
		);
		if (original !== true) return "changed" as const;
		const verified = yield* Effect.raceFirst(
			verifyLiveFiles,
			pollRecording("segments"),
		);
		if (verified === "changed" || !verified) return verified;
		if (
			verified !== "published" &&
			Exit.isSuccess(verified) &&
			verified.value !== null
		)
			return verified.value === manifestSha256
				? verified
				: ("changed" as const);

		// Publication proves which segments produced the MP4. It does not
		// cover transcript edits made while the manifest was in flight.
		const matches = yield* Effect.raceFirst(
			confirmPublishedOriginal,
			pollRecording("original"),
		);
		return matches === true ? verified : ("changed" as const);
	});

	const isCurrentRecording = () =>
		Effect.gen(function* () {
			const liveManifest = liveSegments ? yield* verifySegments : null;
			if (liveManifest === "changed") return false;
			const row = yield* readRecording.pipe(withRecordingReadTimeout);
			if (!row) return false;
			const current = row.video;

			if (liveSegments) {
				if (current.source.type === "desktopMP4") return true;
				if (!liveManifest || liveManifest === "published") return false;
				if (Exit.isFailure(liveManifest))
					return yield* Effect.failCause(liveManifest.cause);
				return liveManifest.value === manifestSha256;
			}

			return (
				current.source.type === video.source.type &&
				("outputKey" in current.source
					? current.source.outputKey
					: undefined) === storedVideo.source.outputKey
			);
		}).pipe(runPromise);

	const confirmRecording = async (
		result: TranslateResult,
	): Promise<TranslateResult> => {
		if (!result.success) return result;
		try {
			return (await isCurrentRecording()) ? result : TRANSCRIPT_CHANGED;
		} catch (error) {
			console.warn("[translateTranscript] Failed to confirm recording:", error);
			return TRANSLATION_FAILED;
		}
	};

	const readCurrentVtt = (key: string) =>
		hasCurrentCaptions(storedVideo, key, bucket.headObject).pipe(
			Effect.flatMap((current) =>
				current ? bucket.getObject(key) : Effect.succeed(Option.none<string>()),
			),
			runPromise,
		);
	const reuploadKey = getCaptionReuploadKey(storedVideo);
	const translatedKey = `${prefix}.${targetLanguage}.vtt`;
	const originalVtt = await readCurrentVtt(originalKey);
	if (Option.isNone(originalVtt) || !hasTranscriptCues(originalVtt.value)) {
		const saved = await readCurrentVtt(translatedKey);
		const translatedVtt = Option.isSome(saved)
			? readStandaloneTranslation(saved.value, reuploadKey)
			: null;
		return translatedVtt
			? confirmRecording({
					success: true,
					translatedVtt,
					message: "Retrieved saved translation",
				})
			: { success: false, message: "Original transcript not found" };
	}

	const source = originalVtt.value;
	const digest = sourceDigest(source);
	const pairKey = JSON.stringify([
		translatedKey,
		video.bucket,
		video.storageIntegrationId,
		reuploadKey ?? manifestSha256,
		digest,
	]);
	const running = translationsInFlight.get(pairKey);
	if (running) return waitForRunningTranslation(running);

	const translation = translateOnce({
		bucket,
		pairKey,
		digest,
		source,
		reuploadKey,
		canWrite: async () => {
			if (readLiveManifest) return isCurrentRecording();
			const current = await bucket.getObject(originalKey).pipe(runPromise);
			return Option.contains(current, source) && isCurrentRecording();
		},
		targetLanguage,
		translatedKey,
		attemptKey: `${video.ownerId}/${videoId}/translation-status/${targetLanguage}.${digest.slice(0, 16)}.json`,
	})
		.then(confirmRecording)
		.finally(() => translationsInFlight.delete(pairKey));
	translationsInFlight.set(pairKey, translation);
	return translation;
}

type VideoBucket = Effect.Effect.Success<
	ReturnType<typeof Storage.getAccessForVideo>
>[0];

interface PairTranslation {
	bucket: VideoBucket;
	pairKey: string;
	digest: string;
	source: string;
	reuploadKey?: string;
	canWrite: () => Promise<boolean>;
	targetLanguage: LanguageCode;
	translatedKey: string;
	attemptKey: string;
}

interface TranslationAttempt {
	state: "pending" | "failed";
	source: string;
	at: number;
}

type TranslationClaim =
	| { kind: "owned"; eTag: string | undefined }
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

const TRANSCRIPT_CHANGED: TranslateResult = {
	success: false,
	message: "Transcript changed during translation",
};

const TRANSLATION_IN_PROGRESS: TranslateResult = {
	success: false,
	inProgress: true,
	message: "Translation in progress",
};

const translationsInFlight = new Map<string, Promise<TranslateResult>>();
const recentTranslationFailures = new Map<string, number>();

function hasRecentFailure(pairKey: string) {
	const failedAt = recentTranslationFailures.get(pairKey);
	return (
		failedAt !== undefined &&
		Date.now() - failedAt < FAILED_TRANSLATION_RETRY_MS
	);
}

function recordFailure(pairKey: string, failedAt: number) {
	for (const [key, value] of recentTranslationFailures) {
		if (Date.now() - value >= FAILED_TRANSLATION_RETRY_MS) {
			recentTranslationFailures.delete(key);
		}
	}
	recentTranslationFailures.set(pairKey, failedAt);
}

async function readStoredTranslation(translation: PairTranslation) {
	try {
		const existing = await translation.bucket
			.getObject(translation.translatedKey)
			.pipe(runPromise);
		return Option.isSome(existing)
			? readCachedTranslation(
					translation.source,
					existing.value,
					translation.reuploadKey,
				)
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
			return { state: value.state, source: value.source, at: value.at };
		}
	} catch {}
	return null;
}

function attemptBody(
	translation: PairTranslation,
	state: TranslationAttempt["state"],
) {
	const attempt: TranslationAttempt = {
		state,
		source: translation.digest,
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
		if (attempt?.source === translation.digest) {
			const age = Date.now() - attempt.at;
			if (attempt.state === "failed" && age < FAILED_TRANSLATION_RETRY_MS) {
				return { kind: "failed", at: attempt.at };
			}
			if (attempt.state === "pending" && age < PENDING_TRANSLATION_LEASE_MS) {
				return { kind: "busy" };
			}
		}
		if (Option.isSome(current) && !current.value.eTag) return unclaimed;

		const written = await bucket
			.putObjectWithETag(
				translation.attemptKey,
				attemptBody(translation, "pending"),
				{
					contentType: "application/json",
					...(Option.isSome(current)
						? { ifMatch: current.value.eTag }
						: { ifNoneMatch: "*" }),
				},
			)
			.pipe(runPromise);
		return { kind: "owned", eTag: written.ETag };
	} catch (error) {
		if (isClaimConflict(error)) return { kind: "busy" };
		console.warn("[translateTranscript] Could not claim translation:", error);
		return unclaimed;
	}
}

async function updateClaim(
	translation: PairTranslation,
	claim: TranslationClaim,
	state: TranslationAttempt["state"],
) {
	const { bucket } = translation;
	if (claim.kind !== "owned" || !claim.eTag || bucket.provider !== "s3") {
		return;
	}
	try {
		const written = await bucket
			.putObjectWithETag(
				translation.attemptKey,
				attemptBody(translation, state),
				{ contentType: "application/json", ifMatch: claim.eTag },
			)
			.pipe(runPromise);
		claim.eTag = written.ETag;
	} catch (error) {
		console.warn("[translateTranscript] Could not update claim:", error);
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
		if (stored) return finishTranslation(translation, stored);

		if (!isAiConfigured()) {
			return { success: false, message: "Translation service not configured" };
		}
		if (hasRecentFailure(translation.pairKey)) return TRANSLATION_FAILED;

		const claim = await claimTranslation(translation);
		if (claim.kind === "failed") {
			recordFailure(translation.pairKey, claim.at);
			return TRANSLATION_FAILED;
		}
		if (claim.kind === "owned") {
			const storedAfterClaim = await readStoredTranslation(translation);
			if (storedAfterClaim) {
				await releaseClaim(translation, claim);
				return finishTranslation(translation, storedAfterClaim);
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
		recordFailure(translation.pairKey, Date.now());
		await updateClaim(translation, claim, "failed");
		return TRANSLATION_FAILED;
	}

	return finishTranslation(translation, {
		translatedVtt,
		kind: "generated",
	}).finally(() => releaseClaim(translation, claim));
}

async function finishTranslation(
	translation: PairTranslation,
	captions: {
		translatedVtt: string;
		kind: "cached" | "backfill" | "generated";
	},
): Promise<TranslateResult> {
	const { translatedVtt, kind } = captions;
	const result = {
		success: true,
		translatedVtt,
		message:
			kind === "generated"
				? "Translation completed"
				: "Retrieved cached translation",
	};
	if (kind === "cached") return result;

	try {
		if (!(await translation.canWrite())) return TRANSCRIPT_CHANGED;
	} catch (error) {
		console.warn("[translateTranscript] Failed to recheck transcript:", error);
		return kind === "backfill" ? result : TRANSLATION_FAILED;
	}

	const cacheBody = withSourceFingerprint(
		translation.source,
		translatedVtt,
		translation.reuploadKey,
	);
	if (cacheBody) {
		await translation.bucket
			.putObject(translation.translatedKey, cacheBody, {
				contentType: "text/vtt",
			})
			.pipe(runPromise)
			.catch((error) => {
				console.error(
					"[translateTranscript] Failed to cache translation:",
					error,
				);
			});
	}

	return result;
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
