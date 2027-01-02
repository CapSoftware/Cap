import type { Video } from "@cap/web-domain";
import { Effect, Exit, Option } from "effect";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	sourceDigest,
	splitTranslationChunks,
	withSourceFingerprint,
} from "@/actions/videos/translation-vtt";
import { readCompletedRecordingManifest } from "@/lib/desktop-recording-verification";
import {
	type GoogleDriveTokenStore,
	getGoogleDriveObjectText,
} from "../../../../packages/web-backend/src/Storage/GoogleDrive";

const ownerId = "owner";
const videoId = "public-video" as Video.VideoId;
const sourceKey = `${ownerId}/${videoId}/transcription.vtt`;
const manifestKey = `${ownerId}/${videoId}/segments/manifest.json`;

type StoredObject = { body: string; eTag: string };

type ReadText = () => Effect.Effect<Option.Option<string>, unknown>;

const mocks = vi.hoisted(() => ({
	objects: new Map<string, { body: string; eTag: string }>(),
	nextETag: 0,
	driveChecksums: true,
	overlappingUploads: new Set<string>(),
	beforeManifestMetadata: vi.fn<() => void | Promise<void>>(),
	afterManifestMetadata: vi.fn<() => void>(),
	provider: "s3" as "s3" | "googleDrive",
	conditionalWritesSupported: true,
	heldMarkerReads: 0,
	beforeMarkerRead: null as (() => void) | null,
	beforeSourceRead: vi.fn<() => void>(),
	beforeVideoRead: vi.fn<() => void>(),
	cachedDriveOriginal: undefined as string | undefined,
	claimWrites: 0,
	storageReads: 0,
	ownerId: "owner",
	manifestSha256: null as string | null,
	manifestReadFailures: 0,
	readManifest: null as ReadText | null,
	readSource: null as ReadText | null,
	receipt: undefined as
		| {
				artifact: { kind: "segments"; manifestSha256: string };
				outputKey?: string;
		  }
		| undefined,
	transcriptionStatus: "COMPLETE",
	source: { type: "webMP4" } as { type: string; outputKey?: string },
	uploadedAt: new Date("2026-12-01T10:00:00Z"),
	writtenAt: new Date("2026-12-01T09:59:00Z"),
	aiConfigured: true,
	generateText: vi.fn(),
	isRateLimited: vi.fn(async () => false),
}));

const store = (key: string, body: string) => {
	mocks.nextETag += 1;
	const stored: StoredObject = { body, eTag: `"etag-${mocks.nextETag}"` };
	mocks.objects.set(key, stored);
	return stored;
};

const storageFailure = (status: number) => ({
	$metadata: { httpStatusCode: status },
});

const markerReadsHeld: Array<() => void> = [];

const afterStorageRoundTrip = <A>(key: string, read: () => A) =>
	Effect.promise(
		() =>
			new Promise<void>((resolve) => {
				mocks.storageReads += 1;
				if (key.includes("/translation-status/") && mocks.heldMarkerReads > 0) {
					markerReadsHeld.push(resolve);
					if (markerReadsHeld.length === mocks.heldMarkerReads) {
						mocks.heldMarkerReads = 0;
						for (const release of markerReadsHeld.splice(0)) release();
					}
					return;
				}
				setTimeout(resolve, 0);
			}),
	).pipe(Effect.map(read));

vi.mock("@cap/env", () => ({
	serverEnv: () => ({
		GOOGLE_CLIENT_ID: "client-id",
		GOOGLE_CLIENT_SECRET: "client-secret",
	}),
}));
vi.mock("@cap/database", () => ({
	db: () => ({
		select: () => ({
			from: () => ({
				leftJoin() {
					return this;
				},
				where: () => {
					mocks.beforeVideoRead();
					return Object.assign(
						Promise.resolve([
							{
								video: {
									id: videoId,
									ownerId: mocks.ownerId,
									transcriptionStatus: mocks.transcriptionStatus,
									bucketId: null,
									source: mocks.source,
								},
								metadata: { desktopRecordingUpload: mocks.receipt },
								manifestSha256: mocks.manifestSha256,
							},
						]),
						{ limit: async () => [{ updatedAt: mocks.uploadedAt }] },
					);
				},
			}),
		}),
	}),
}));
vi.mock("@cap/web-backend", () => ({
	provideOptionalAuth: (effect: unknown) => effect,
	VideosPolicy: Effect.succeed({ canView: () => Effect.void }),
	Storage: {
		getAccessForVideo: () =>
			Effect.succeed([
				{
					provider: mocks.provider,
					getObjectChecksums: (keys: readonly string[]) =>
						Effect.promise(async () => {
							await mocks.beforeManifestMetadata();
							const checksums = keys.map((key) => {
								const object = mocks.objects.get(key);
								if (!object) return null;
								if (!mocks.driveChecksums) return undefined;
								return {
									sha256: sourceDigest(object.body),
									settled: !mocks.overlappingUploads.has(key),
								};
							});
							mocks.afterManifestMetadata();
							return checksums;
						}),
					headObject: (key: string) =>
						Effect.sync(() => {
							const object = mocks.objects.get(key);
							return {
								LastModified: mocks.writtenAt,
								RecordingContentSHA256:
									mocks.driveChecksums && object
										? sourceDigest(object.body)
										: undefined,
							};
						}),
					getObject: (key: string, options?: { allowCachedText?: boolean }) =>
						Effect.suspend(() => {
							if (
								key === sourceKey &&
								options?.allowCachedText &&
								mocks.cachedDriveOriginal !== undefined
							)
								return Effect.succeedSome(mocks.cachedDriveOriginal);
							if (key === sourceKey && mocks.readSource)
								return mocks.readSource();
							if (key === manifestKey && mocks.readManifest) {
								return mocks.readManifest();
							}
							if (key === manifestKey && mocks.manifestReadFailures > 0) {
								mocks.manifestReadFailures -= 1;
								return Effect.fail({ cause: storageFailure(503) });
							}
							return afterStorageRoundTrip(key, () => {
								if (key === sourceKey) mocks.beforeSourceRead();
								return Option.fromNullable(mocks.objects.get(key)?.body);
							});
						}),
					getObjectWithETag: (key: string) =>
						afterStorageRoundTrip(key, () => {
							const beforeRead = mocks.beforeMarkerRead;
							mocks.beforeMarkerRead = null;
							beforeRead?.();
							const stored = mocks.objects.get(key);
							return stored
								? Option.some({ body: stored.body, eTag: stored.eTag })
								: Option.none();
						}),
					putObject: (key: string, body: string) =>
						Effect.sync(() => {
							store(key, body);
						}),
					putObjectWithETag: (
						key: string,
						body: string,
						fields?: { ifMatch?: string; ifNoneMatch?: string },
					) =>
						Effect.suspend(() => {
							mocks.claimWrites += 1;
							const conditional =
								fields?.ifMatch !== undefined ||
								fields?.ifNoneMatch !== undefined;
							if (conditional && !mocks.conditionalWritesSupported) {
								return Effect.fail({ cause: storageFailure(501) });
							}
							const existing = mocks.objects.get(key);
							if (
								(fields?.ifNoneMatch === "*" && existing) ||
								(fields?.ifMatch !== undefined &&
									existing?.eTag !== fields.ifMatch)
							) {
								return Effect.fail({ cause: storageFailure(412) });
							}
							return Effect.succeed({ ETag: store(key, body).eTag });
						}),
					deleteObject: (key: string) =>
						Effect.sync(() => {
							mocks.objects.delete(key);
						}),
				},
				Option.none(),
			]),
	},
}));
vi.mock("@/lib/server", () => ({
	runPromise: (effect: Effect.Effect<unknown, unknown>) =>
		Effect.runPromiseExit(effect).then((exit) => {
			if (Exit.isFailure(exit)) throw exit;
			return exit.value;
		}),
	runPromiseExit: Effect.runPromiseExit,
}));
vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: (video: unknown) => video,
}));
vi.mock("@/lib/ai/provider", () => ({
	isAiConfigured: () => mocks.aiConfigured,
}));
vi.mock("@/lib/ai/run", () => ({
	runWithAiProviders: (
		_role: string,
		run: (selection: unknown) => Promise<unknown>,
	) => run({ model: () => "model", supportsTemperature: false }),
}));
vi.mock("ai", () => ({ generateText: mocks.generateText }));
vi.mock("@/lib/rate-limit", () => ({
	RATE_LIMIT_IDS: { TRANSLATE_TRANSCRIPT: "rl_translate_transcript" },
	isRateLimited: mocks.isRateLimited,
}));

const makeSource = (prefix: string) =>
	[
		"WEBVTT",
		...Array.from(
			{ length: 120 },
			(_, index) =>
				`${index + 1}\n00:00:${String(index % 60).padStart(2, "0")}.000 --> 00:00:${String(
					index % 60,
				).padStart(
					2,
					"0",
				)}.900\n${prefix} line ${index} with some words to translate`,
		),
	].join("\n\n");

const source = makeSource("Original");
const recordingManifest = (segments: number[]) =>
	JSON.stringify({
		version: 2,
		video_init_uploaded: true,
		audio_init_uploaded: true,
		video_segments: segments,
		audio_segments: segments,
		is_complete: true,
	});
const manifest = recordingManifest([1]);
const replacementManifest = recordingManifest([1, 2]);
const originalHash = readCompletedRecordingManifest(manifest).manifestSha256;
const replacementHash =
	readCompletedRecordingManifest(replacementManifest).manifestSha256;
const publishedKey = `${ownerId}/${videoId}/.recording/outputs/generation/attempt.mp4`;
const reuploadSource = {
	type: "desktopMP4",
	outputKey: `${ownerId}/${videoId}/.recording/outputs/reupload-1/result.mp4`,
};
const nextReuploadSource = {
	type: "desktopMP4",
	outputKey: `${ownerId}/${videoId}/.recording/outputs/reupload-2/result.mp4`,
};
const chunkCount = splitTranslationChunks(source)?.length ?? 0;

const markerKey = (vtt: string, language = "ja") =>
	`${ownerId}/${videoId}/translation-status/${language}.${sourceDigest(vtt).slice(0, 16)}.json`;

const markerKeys = () =>
	[...mocks.objects.keys()].filter((key) => key.endsWith(".json"));

const translatedChunk = (prompt: string) => {
	const chunk = prompt.split("VTT content to translate:\n\n")[1] ?? "";
	return chunk
		.split("\n\n")
		.map((block) =>
			block
				.split("\n")
				.map((line, index, lines) =>
					index > lines.findIndex((value) => value.includes("-->")) &&
					lines.some((value) => value.includes("-->"))
						? `ja ${line}`
						: line,
				)
				.join("\n"),
		)
		.join("\n\n");
};

const succeed = () =>
	mocks.generateText.mockImplementation(
		async ({ prompt }: { prompt: string }) => {
			await new Promise((resolve) => setTimeout(resolve, 5));
			return { text: translatedChunk(prompt), finishReason: "stop" };
		},
	);

const fail = () =>
	mocks.generateText.mockImplementation(async () => ({
		text: "WEBVTT\n\nnot a translation",
		finishReason: "stop",
	}));

const failSourceRecheck = (beforeFailure?: () => void) => {
	mocks.beforeSourceRead
		.mockReturnValueOnce(undefined)
		.mockImplementationOnce(() => {
			beforeFailure?.();
			throw new Error("Storage unavailable");
		});
};

const loadAction = async () => {
	vi.resetModules();
	return (await import("@/actions/videos/translate-transcript"))
		.translateTranscript;
};

beforeEach(() => {
	mocks.objects = new Map();
	mocks.nextETag = 0;
	mocks.driveChecksums = true;
	mocks.overlappingUploads.clear();
	mocks.beforeManifestMetadata.mockReset();
	mocks.afterManifestMetadata.mockReset();
	mocks.claimWrites = 0;
	mocks.storageReads = 0;
	mocks.heldMarkerReads = 0;
	mocks.beforeMarkerRead = null;
	mocks.beforeSourceRead.mockReset();
	mocks.beforeVideoRead.mockReset();
	mocks.cachedDriveOriginal = undefined;
	store(sourceKey, source);
	mocks.provider = "s3";
	mocks.ownerId = ownerId;
	mocks.manifestSha256 = null;
	mocks.manifestReadFailures = 0;
	mocks.readManifest = null;
	mocks.readSource = null;
	mocks.receipt = undefined;
	mocks.transcriptionStatus = "COMPLETE";
	mocks.source = { type: "webMP4" };
	mocks.conditionalWritesSupported = true;
	mocks.aiConfigured = true;
	mocks.generateText.mockReset();
	mocks.isRateLimited.mockClear();
});

afterEach(() => {
	vi.unstubAllGlobals();
	vi.useRealTimers();
});

describe("translateTranscript runs one translation pass per video and language", () => {
	it("shares one pass between concurrent requests for the same pair", async () => {
		expect(chunkCount).toBeGreaterThan(1);
		succeed();
		const translateTranscript = await loadAction();

		const results = await Promise.all(
			Array.from({ length: 20 }, () => translateTranscript(videoId, "ja")),
		);

		expect(mocks.generateText).toHaveBeenCalledTimes(chunkCount);
		expect(results.every((result) => result.success)).toBe(true);
		expect(new Set(results.map((result) => result.translatedVtt)).size).toBe(1);
		expect(results[0]?.translatedVtt).toContain("ja Original line 0");
		expect(mocks.isRateLimited).toHaveBeenCalledTimes(20);
	});

	it("translates the captions of a new upload once they are new", async () => {
		succeed();
		mocks.source = reuploadSource;
		const translateTranscript = await loadAction();

		mocks.writtenAt = new Date("2026-12-01T09:59:00Z");
		await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
			success: false,
		});
		expect(mocks.generateText).not.toHaveBeenCalled();
		expect([...mocks.objects.keys()]).toEqual([sourceKey]);

		mocks.writtenAt = new Date("2026-12-01T10:01:00Z");
		await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
			success: true,
		});
	});

	it.each(["PROCESSING", "ERROR"])(
		"refuses cached and new translations for fresh Drive captions while transcription is %s",
		async (status) => {
			mocks.provider = "googleDrive";
			mocks.source = reuploadSource;
			mocks.transcriptionStatus = status;
			mocks.writtenAt = new Date("2026-12-01T10:01:00Z");
			const saved = withSourceFingerprint(source, makeSource("Hola"));
			if (!saved) throw new Error("Missing saved translation");
			store(`${ownerId}/${videoId}/transcription.es.vtt`, saved);
			succeed();
			const translateTranscript = await loadAction();

			const results = await Promise.all([
				translateTranscript(videoId, "es"),
				translateTranscript(videoId, "ja"),
			]);
			expect(results.map((result) => result.success)).toEqual([false, false]);
			expect(mocks.storageReads).toBe(0);
			expect(mocks.generateText).not.toHaveBeenCalled();
		},
	);

	it("lets only one instance claim a pair when several start together", async () => {
		succeed();
		const instances = [];
		for (let index = 0; index < 3; index++) {
			instances.push(await loadAction());
		}
		expect(new Set(instances).size).toBe(3);
		mocks.heldMarkerReads = instances.length;

		const results = await Promise.all(
			instances.map((translateTranscript) =>
				translateTranscript(videoId, "ja"),
			),
		);

		expect(mocks.generateText).toHaveBeenCalledTimes(chunkCount);
		expect(results.every((result) => result.success)).toBe(true);
		expect(new Set(results.map((result) => result.translatedVtt)).size).toBe(1);
	});

	it("serves the stored translation afterwards without another pass", async () => {
		succeed();
		const translateTranscript = await loadAction();
		const first = await translateTranscript(videoId, "ja");
		expect(
			mocks.objects.has(`${ownerId}/${videoId}/transcription.ja.vtt`),
		).toBe(true);
		mocks.generateText.mockClear();

		const fresh = await loadAction();
		const second = await fresh(videoId, "ja");

		expect(mocks.generateText).not.toHaveBeenCalled();
		expect(second).toMatchObject({
			success: true,
			translatedVtt: first.translatedVtt,
		});
		expect(markerKeys()).toEqual([]);
	});

	it.each([undefined, "", " \t\r\n", "WEBVTT\n\n"])(
		"opens saved Spanish captions when the original is %j",
		async (original) => {
			const spanish =
				"WEBVTT\n\n1\n00:00:00.500 --> 00:00:02.000\nBuenos días.";
			const saved = withSourceFingerprint(
				spanish.replace("Buenos días.", "Good morning."),
				spanish,
			);
			if (!saved) throw new Error("Missing saved captions");
			if (original === undefined) mocks.objects.delete(sourceKey);
			else store(sourceKey, original);
			store(`${ownerId}/${videoId}/transcription.es.vtt`, saved);
			const translateTranscript = await loadAction();

			await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
				success: true,
				translatedVtt: spanish,
			});
			await expect(translateTranscript(videoId, "fr")).resolves.toMatchObject({
				success: false,
			});
			expect(mocks.generateText).not.toHaveBeenCalled();
			expect(mocks.claimWrites).toBe(0);
			expect(
				mocks.objects.get(`${ownerId}/${videoId}/transcription.es.vtt`)?.body,
			).toBe(saved);
		},
	);

	it("reads legacy translations without AI only while the original is missing", async () => {
		mocks.aiConfigured = false;
		mocks.objects.delete(sourceKey);
		const spanish = makeSource("Hola");
		store(`${ownerId}/${videoId}/transcription.es.vtt`, spanish);
		const translateTranscript = await loadAction();

		await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
			success: true,
			translatedVtt: spanish,
		});
		store(sourceKey, source);
		await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
			success: false,
		});
		expect(mocks.generateText).not.toHaveBeenCalled();
		expect(mocks.claimWrites).toBe(0);
	});

	it("only opens saved translations written after the replacement upload", async () => {
		mocks.source = reuploadSource;
		mocks.writtenAt = new Date("2026-12-01T09:59:00Z");
		mocks.objects.delete(sourceKey);
		store(`${ownerId}/${videoId}/transcription.es.vtt`, makeSource("Hola"));
		const translateTranscript = await loadAction();

		await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
			success: false,
		});
		mocks.writtenAt = new Date("2026-12-01T10:01:00Z");
		await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
			success: true,
			translatedVtt: makeSource("Hola"),
		});
		expect(mocks.generateText).not.toHaveBeenCalled();
	});

	it.each([
		["the first upload", undefined],
		["a previous reupload", ".recording/outputs/reupload-0/result.mp4"],
	] as const)(
		"keeps matching captions from %s available after Original disappears",
		async (_, previousKey) => {
			mocks.provider = "googleDrive";
			mocks.source = reuploadSource;
			mocks.writtenAt = new Date("2026-12-01T10:01:00Z");
			mocks.aiConfigured = false;
			const spanish = makeSource("Hola");
			const key = `${ownerId}/${videoId}/transcription.es.vtt`;
			const saved = withSourceFingerprint(source, spanish, previousKey);
			if (!saved) throw new Error("Missing saved translation");
			store(key, saved);
			const translateTranscript = await loadAction();
			const expected = { success: true, translatedVtt: spanish };

			await expect(translateTranscript(videoId, "es")).resolves.toMatchObject(
				expected,
			);
			const stored = mocks.objects.get(key);
			await expect(translateTranscript(videoId, "es")).resolves.toMatchObject(
				expected,
			);
			expect(mocks.objects.get(key)).toBe(stored);

			mocks.objects.delete(sourceKey);
			const reopen = await loadAction();
			await expect(reopen(videoId, "es")).resolves.toMatchObject(expected);
			expect(mocks.generateText).not.toHaveBeenCalled();
		},
	);

	it.each([
		["unchanged", "COMPLETE", reuploadSource, true],
		["processing", "PROCESSING", reuploadSource, false],
		["replaced", "COMPLETE", nextReuploadSource, false],
	] as const)(
		"only serves verified captions for the same recording when Drive fails (%s)",
		async (_, status, recording, available) => {
			mocks.provider = "googleDrive";
			mocks.source = reuploadSource;
			mocks.writtenAt = new Date("2026-12-01T10:01:00Z");
			const spanish = makeSource("Hola");
			const key = `${ownerId}/${videoId}/transcription.es.vtt`;
			const saved = withSourceFingerprint(source, spanish);
			if (!saved) throw new Error("Missing saved translation");
			const previous = store(key, saved);
			failSourceRecheck(() => {
				mocks.transcriptionStatus = status;
				mocks.source = recording;
			});
			const translateTranscript = await loadAction();

			const result = await translateTranscript(videoId, "es");
			expect(result.success).toBe(available);
			expect(result.translatedVtt).toBe(available ? spanish : undefined);
			expect(mocks.objects.get(key)).toBe(previous);
			expect(mocks.generateText).not.toHaveBeenCalled();
		},
	);

	it.each([
		["default output", undefined, undefined, originalHash, true],
		["published output", publishedKey, publishedKey, originalHash, true],
		[
			"replaced output",
			reuploadSource.outputKey,
			publishedKey,
			originalHash,
			false,
		],
		["new manifest", publishedKey, publishedKey, replacementHash, false],
	] as const)(
		"only keeps early captions for the MP4 published from those segments (%s)",
		async (_, outputKey, receiptKey, manifestSha256, available) => {
			const spanish = makeSource("Hola");
			const saved = withSourceFingerprint(source, spanish);
			if (!saved) throw new Error("Missing saved translation");
			store(`${ownerId}/${videoId}/transcription.es.vtt`, saved);
			mocks.source = { type: "desktopSegments" };
			mocks.manifestSha256 = originalHash;
			mocks.beforeSourceRead.mockImplementationOnce(() => {
				mocks.source = { type: "desktopMP4", outputKey };
				mocks.manifestSha256 = manifestSha256;
				mocks.receipt = {
					artifact: { kind: "segments", manifestSha256 },
					outputKey: receiptKey,
				};
			});
			const translateTranscript = await loadAction();

			const result = await translateTranscript(videoId, "es");
			expect(result.success).toBe(available);
			expect(result.translatedVtt).toBe(available ? spanish : undefined);
			expect(mocks.generateText).not.toHaveBeenCalled();
		},
	);

	it("accepts a matching MP4 receipt when the live manifest becomes unavailable after publication", async () => {
		store(manifestKey, manifest);
		mocks.source = { type: "desktopSegments" };
		mocks.beforeSourceRead.mockImplementationOnce(() => {
			mocks.manifestReadFailures = Number.POSITIVE_INFINITY;
			mocks.manifestSha256 = originalHash;
			mocks.source = { type: "desktopMP4", outputKey: publishedKey };
			mocks.receipt = {
				artifact: { kind: "segments", manifestSha256: originalHash },
				outputKey: publishedKey,
			};
		});
		succeed();
		const translateTranscript = await loadAction();

		await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
			success: true,
		});
	});

	it("saves and reuses a finished translation after slow S3 manifest verification", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
		mocks.source = { type: "desktopSegments" };
		mocks.manifestSha256 = originalHash;
		const pending = Promise.withResolvers<string>();
		mocks.readManifest = () =>
			Effect.promise(() => pending.promise).pipe(Effect.asSome);
		succeed();
		const translateTranscript = await loadAction();
		const initial = translateTranscript(videoId, "ja");
		await vi.advanceTimersByTimeAsync(3_000);
		expect(mocks.generateText).toHaveBeenCalledTimes(chunkCount);
		pending.resolve(manifest);
		await vi.advanceTimersByTimeAsync(100);
		const first = await initial;
		expect(first.success).toBe(true);

		const retry = translateTranscript(videoId, "ja");
		await vi.advanceTimersByTimeAsync(100);
		await expect(retry).resolves.toMatchObject({
			success: true,
			translatedVtt: first.translatedVtt,
		});
		expect(mocks.generateText).toHaveBeenCalledTimes(chunkCount);
	});

	it.each(["generated", "cached"])(
		"rejects %s translations when a cue is edited during manifest verification",
		async (kind) => {
			mocks.source = { type: "desktopSegments" };
			mocks.manifestSha256 = originalHash;
			const started = Promise.withResolvers<void>();
			const pending = Promise.withResolvers<string>();
			mocks.readManifest = () => {
				started.resolve();
				return Effect.promise(() => pending.promise).pipe(Effect.asSome);
			};
			const key = `${ownerId}/${videoId}/transcription.ja.vtt`;
			if (kind === "cached") {
				const saved = withSourceFingerprint(source, makeSource("こんにちは"));
				if (!saved) throw new Error("Missing saved translation");
				store(key, saved);
			}
			succeed();
			const translateTranscript = await loadAction();
			const reading = translateTranscript(videoId, "ja");
			await started.promise;
			store(sourceKey, makeSource("Edited"));
			pending.resolve(manifest);
			await expect(reading).resolves.toMatchObject({
				success: false,
				message: "Transcript changed during translation",
			});
			if (kind === "generated") expect(mocks.objects.has(key)).toBe(false);
		},
	);

	const readDriveText = (fileId: string, tokenStore?: GoogleDriveTokenStore) =>
		getGoogleDriveObjectText(
			{ folderId: "folder", refreshToken: "unused" },
			fileId,
			tokenStore ?? {
				cacheKey: "translation-retry",
				getInitialAccessTokenCache: () =>
					Effect.succeedSome({
						accessToken: "test",
						expiresAt: new Date(Date.now() + 3_600_000),
					}),
				getAccessTokenCache: () => Effect.die("Unexpected token lookup"),
				claimRefreshLease: () => Effect.die("Unexpected token refresh"),
				saveAccessTokenCache: () => Effect.die("Unexpected token write"),
				releaseRefreshLease: () => Effect.die("Unexpected lease release"),
			},
		).pipe(Effect.asSome);

	const prepareDriveCaptions = (tokenStore?: GoogleDriveTokenStore) => {
		mocks.provider = "googleDrive";
		mocks.source = { type: "desktopSegments" };
		mocks.manifestSha256 = originalHash;
		store(manifestKey, manifest);
		const spanish = makeSource("Hola");
		const saved = withSourceFingerprint(source, spanish);
		if (!saved) throw new Error("Missing saved translation");
		store(`${ownerId}/${videoId}/transcription.es.vtt`, saved);
		mocks.readManifest = () => readDriveText("manifest", tokenStore);
		return spanish;
	};

	it.each(["cached", "standalone", "generated"])(
		"withholds %s captions if the replacement Drive manifest disappears before verification",
		async (kind) => {
			prepareDriveCaptions();
			if (kind === "standalone") mocks.objects.delete(sourceKey);
			if (kind === "generated") succeed();
			mocks.readManifest = null;
			mocks.beforeManifestMetadata.mockImplementationOnce(() => {
				store(manifestKey, replacementManifest);
				mocks.driveChecksums = false;
				mocks.readManifest = () => Effect.succeedNone;
			});
			const translateTranscript = await loadAction();
			const language = kind === "generated" ? "ja" : "es";
			const key = `${ownerId}/${videoId}/transcription.${language}.vtt`;
			const previous = mocks.objects.get(key);
			await expect(
				translateTranscript(videoId, language),
			).resolves.toMatchObject({
				success: false,
				message: "Transcript changed during translation",
			});
			expect(mocks.objects.get(key)).toBe(previous);
		},
	);

	it("skips translation when neither the job nor storage identifies the live recording", async () => {
		mocks.source = { type: "desktopSegments" };
		succeed();
		const translateTranscript = await loadAction();
		const result = await translateTranscript(videoId, "ja");
		expect(result.success).toBe(false);
		expect(mocks.generateText).not.toHaveBeenCalled();
	});

	it("opens saved captions after two rate-limited Drive listings without downloading the manifest again", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
		const spanish = prepareDriveCaptions();
		mocks.objects.delete(sourceKey);
		const listings = Promise.withResolvers<void>();
		mocks.beforeManifestMetadata.mockReturnValueOnce(listings.promise);
		mocks.readManifest = () => {
			mocks.readManifest = () => Effect.fail(storageFailure(503));
			return Effect.succeedSome(manifest);
		};
		const translateTranscript = await loadAction();
		const reading = translateTranscript(videoId, "es");
		await vi.advanceTimersByTimeAsync(44_000);
		listings.resolve();
		await expect(reading).resolves.toMatchObject({
			success: true,
			translatedVtt: spanish,
		});
	});

	it("opens saved translations and saves new ones for Drive WebVTT with a UTF-8 BOM", async () => {
		const spanish = prepareDriveCaptions();
		const original = store(sourceKey, `\uFEFF${source}`);
		mocks.readSource = () => readDriveText("original");
		mocks.readManifest = null;
		vi.stubGlobal("fetch", async () => new Response(original.body));
		const translateTranscript = await loadAction();
		await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
			success: true,
			translatedVtt: spanish,
		});
		expect(mocks.generateText).not.toHaveBeenCalled();

		succeed();
		const japanese = await translateTranscript(videoId, "ja");
		expect(japanese.success).toBe(true);
		expect(
			mocks.objects.get(`${ownerId}/${videoId}/transcription.ja.vtt`)?.body,
		).toContain("ja Original line 0");
	});

	it.each(["edited", "deleted"])(
		"rejects saved captions when Original is %s directly in Drive",
		async (change) => {
			prepareDriveCaptions();
			mocks.cachedDriveOriginal = source;
			mocks.readManifest = () => {
				if (mocks.beforeSourceRead.mock.calls.length > 1) {
					if (change === "edited") store(sourceKey, makeSource("Edited"));
					else mocks.objects.delete(sourceKey);
				}
				return Effect.succeedSome(manifest);
			};
			const translateTranscript = await loadAction();
			await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
				success: false,
				message: "Transcript changed during translation",
			});
		},
	);

	it("rejects a replacement manifest uploaded while rereading Original", async () => {
		mocks.source = { type: "desktopSegments" };
		mocks.manifestSha256 = originalHash;
		store(manifestKey, manifest);
		const saved = withSourceFingerprint(source, makeSource("Hola"));
		if (!saved) throw new Error("Missing saved translation");
		store(`${ownerId}/${videoId}/transcription.es.vtt`, saved);
		mocks.beforeSourceRead
			.mockReturnValueOnce(undefined)
			.mockImplementationOnce(() => {
				store(manifestKey, replacementManifest);
			});
		const translateTranscript = await loadAction();
		await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
			success: false,
			message: "Transcript changed during translation",
		});
	});

	it.each(["manifest", "Original"])(
		"withholds saved captions when Drive replaces the manifest during the last %s download",
		async (file) => {
			prepareDriveCaptions();
			if (file === "manifest") {
				mocks.readManifest = () => {
					store(manifestKey, replacementManifest);
					return Effect.succeedSome(manifest);
				};
			} else {
				mocks.driveChecksums = false;
				mocks.readManifest = null;
				mocks.beforeSourceRead
					.mockReturnValueOnce(undefined)
					.mockReturnValueOnce(undefined)
					.mockImplementationOnce(() => {
						store(manifestKey, replacementManifest);
					});
			}
			const translateTranscript = await loadAction();
			await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
				success: false,
				message: "Transcript changed during translation",
			});
		},
	);

	it.each(["edit", "delete"])(
		"discards saved captions after an Original %s during a Drive metadata retry",
		async (change) => {
			prepareDriveCaptions();
			mocks.readManifest = null;
			mocks.beforeManifestMetadata.mockImplementationOnce(() => {
				if (change === "edit") store(sourceKey, makeSource("Edited"));
				else mocks.objects.delete(sourceKey);
			});
			const translateTranscript = await loadAction();
			await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
				success: false,
				message: "Transcript changed during translation",
			});
		},
	);

	it.each([
		["manifest", manifestKey, replacementManifest],
		["Original", sourceKey, makeSource("Edited")],
	])(
		"rereads %s when an upload overlapping the listing lands after Drive lists the old checksum",
		async (_, key, replacement) => {
			const spanish = prepareDriveCaptions();
			mocks.readManifest = null;
			mocks.overlappingUploads.add(key);
			const translateTranscript = await loadAction();
			await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
				success: true,
				translatedVtt: spanish,
			});

			mocks.afterManifestMetadata.mockImplementationOnce(() => {
				store(key, replacement);
			});
			await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
				success: false,
				message: "Transcript changed during translation",
			});
		},
	);

	it("opens saved captions when Drive throttles downloads after a matching listing", async () => {
		const spanish = prepareDriveCaptions();
		let listed = false;
		mocks.beforeManifestMetadata.mockImplementation(() => {
			listed = true;
		});
		const download = (body: string) => () =>
			listed
				? Effect.fail({ cause: storageFailure(429) })
				: Effect.succeedSome(body);
		mocks.readManifest = download(manifest);
		mocks.readSource = download(source);
		const translateTranscript = await loadAction();
		await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
			success: true,
			translatedVtt: spanish,
		});
	});

	it("rejects a replaced manifest even when the previous MP4 publishes during its upload", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
		prepareDriveCaptions();
		mocks.overlappingUploads.add(manifestKey).add(sourceKey);
		let reads = 0;
		mocks.readManifest = () =>
			++reads > 1 ? Effect.never : Effect.succeedSome(manifest);
		mocks.beforeManifestMetadata.mockImplementationOnce(() => {
			store(manifestKey, replacementManifest);
			mocks.source = { type: "desktopMP4", outputKey: publishedKey };
			mocks.receipt = {
				artifact: { kind: "segments", manifestSha256: originalHash },
				outputKey: publishedKey,
			};
		});
		const translateTranscript = await loadAction();
		const result = translateTranscript(videoId, "es");
		await vi.advanceTimersByTimeAsync(4_000);
		await expect(result).resolves.toMatchObject({
			success: false,
			message: "Transcript changed during translation",
		});
	});

	it.each(["cached", "generated"])(
		"discards %s captions edited before a matching MP4 interrupts a manifest read",
		async (kind) => {
			vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
			prepareDriveCaptions();
			mocks.readManifest = () => Effect.never;
			const language = kind === "cached" ? "es" : "ja";
			succeed();
			const translateTranscript = await loadAction();
			const result = translateTranscript(videoId, language);
			await vi.advanceTimersByTimeAsync(1_000);
			store(sourceKey, makeSource("Edited"));
			mocks.source = { type: "desktopMP4", outputKey: publishedKey };
			mocks.receipt = {
				artifact: { kind: "segments", manifestSha256: originalHash },
				outputKey: publishedKey,
			};
			await vi.advanceTimersByTimeAsync(2_000);
			expect(await Promise.race([result, Promise.resolve(null)])).toMatchObject(
				{
					success: false,
					message: "Transcript changed during translation",
				},
			);
			expect(
				mocks.objects.has(`${ownerId}/${videoId}/transcription.ja.vtt`),
			).toBe(false);
		},
	);

	it.each(["interim", "final"])(
		"requires a successful final recording lookup after a failed %s check",
		async (stage) => {
			vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
			const spanish = prepareDriveCaptions();
			const pending = Promise.withResolvers<string>();
			mocks.readManifest = () =>
				Effect.promise(() => pending.promise).pipe(Effect.asSome);
			const translateTranscript = await loadAction();
			const reading = translateTranscript(videoId, "es");
			await vi.advanceTimersByTimeAsync(1_000);
			mocks.beforeVideoRead.mockImplementationOnce(() => {
				throw new Error("Temporary lookup failure");
			});
			if (stage === "interim") await vi.advanceTimersByTimeAsync(2_000);
			pending.resolve(manifest);
			await vi.advanceTimersByTimeAsync(100);
			const result = await reading;
			expect(result.success).toBe(stage === "interim");
			expect(result.translatedVtt).toBe(
				stage === "interim" ? spanish : undefined,
			);
		},
	);

	it.each(["claim", "release"])(
		"finishes the manifest check while a Drive lease %s is blocked",
		async (stage) => {
			vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
			const write = Promise.withResolvers<void>();
			const released = Promise.withResolvers<string>();
			let lease: string | undefined;
			const spanish = prepareDriveCaptions({
				cacheKey: `blocked-${stage}`,
				getInitialAccessTokenCache: () => Effect.succeedNone,
				getAccessTokenCache: () => Effect.die("Unexpected token lookup"),
				claimRefreshLease: (id) =>
					Effect.promise(async () => {
						lease = id;
						if (stage === "claim") await write.promise;
						return true;
					}),
				saveAccessTokenCache: () => Effect.die("Unexpected token write"),
				releaseRefreshLease: (id) =>
					Effect.promise(async () => {
						if (stage === "release") await write.promise;
						released.resolve(id);
					}),
			});
			vi.stubGlobal("fetch", () => new Promise<Response>(() => {}));
			const translateTranscript = await loadAction();
			const reading = translateTranscript(videoId, "es");
			await vi.advanceTimersByTimeAsync(3_000);
			expect(lease).toBeTruthy();
			if (stage === "claim") {
				mocks.source = { type: "desktopMP4", outputKey: publishedKey };
				mocks.receipt = {
					artifact: { kind: "segments", manifestSha256: originalHash },
					outputKey: publishedKey,
				};
			}
			await vi.advanceTimersByTimeAsync(stage === "claim" ? 2_000 : 38_000);
			const result = await Promise.race([reading, Promise.resolve(null)]);
			write.resolve();
			await expect(released.promise).resolves.toBe(lease);
			expect(result?.success).toBe(stage === "claim");
			expect(result?.translatedVtt).toBe(
				stage === "claim" ? spanish : undefined,
			);
		},
	);

	it.each(["manifest", "Original"])(
		"honors repeated Drive Retry-After responses for %s without losing saved captions",
		async (file) => {
			vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
			const spanish = prepareDriveCaptions();
			if (file === "Original") {
				mocks.readManifest = () => Effect.succeedSome(manifest);
				mocks.beforeSourceRead.mockImplementationOnce(() => {
					mocks.readSource = () => readDriveText("original");
				});
			}
			let attempts = 0;
			const request = vi.fn(async () => {
				attempts++;
				return attempts % 3 === 0
					? new Response(file === "manifest" ? manifest : source)
					: new Response(null, {
							status: 429,
							headers: { "Retry-After": "11" },
						});
			});
			vi.stubGlobal("fetch", request);
			const translateTranscript = await loadAction();
			const result = translateTranscript(videoId, "es");
			await vi.advanceTimersByTimeAsync(10_999);
			expect(request).toHaveBeenCalledTimes(1);
			await vi.advanceTimersByTimeAsync(11_000);
			expect(request).toHaveBeenCalledTimes(2);
			await vi.advanceTimersByTimeAsync(1_000);
			expect(await Promise.race([result, Promise.resolve(null)])).toMatchObject(
				{
					success: true,
					translatedVtt: spanish,
				},
			);
			expect(request).toHaveBeenCalledTimes(3);
			expect(mocks.generateText).not.toHaveBeenCalled();
		},
	);

	it.each([
		["manifest", "published"],
		["manifest", "replaced"],
		["manifest", "still live"],
		["Original", "processing"],
		["final Original", "replaced"],
	] as const)(
		"stops a stalled Drive %s read when the recording changes or times out (%s)",
		async (file, state) => {
			vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
			const spanish = prepareDriveCaptions();
			if (file !== "manifest") {
				mocks.readManifest = () => Effect.succeedSome(manifest);
				if (file === "final Original") {
					mocks.driveChecksums = false;
					mocks.beforeSourceRead.mockReturnValueOnce(undefined);
				}
				mocks.beforeSourceRead.mockImplementationOnce(() => {
					mocks.readSource = () => readDriveText("original");
				});
			}
			const request = vi.fn(
				(_url: string, init?: RequestInit) =>
					new Promise<Response>((_resolve, reject) => {
						const signal = init?.signal;
						signal?.addEventListener("abort", () => reject(signal.reason), {
							once: true,
						});
					}),
			);
			vi.stubGlobal("fetch", request);
			const translateTranscript = await loadAction();
			const reading = translateTranscript(videoId, "es");
			await vi.advanceTimersByTimeAsync(5_000);
			const signal = request.mock.calls[0]?.[1]?.signal;
			expect(signal?.aborted).toBe(false);

			if (state === "processing") mocks.transcriptionStatus = "PROCESSING";
			if (state === "published") {
				mocks.readSource = () => Effect.fail({ cause: storageFailure(503) });
				mocks.source = { type: "desktopMP4", outputKey: publishedKey };
				mocks.receipt = {
					artifact: { kind: "segments", manifestSha256: originalHash },
					outputKey: publishedKey,
				};
			}
			if (state === "replaced") mocks.manifestSha256 = replacementHash;
			await vi.advanceTimersByTimeAsync(
				state === "still live" ? 36_000 : 2_000,
			);

			expect(request).toHaveBeenCalledTimes(1);
			expect(signal?.aborted).toBe(true);
			const result = await reading;
			expect(result.success).toBe(state === "published");
			expect(result.translatedVtt).toBe(
				state === "published" ? spanish : undefined,
			);
			expect(mocks.generateText).not.toHaveBeenCalled();
		},
	);

	it.each([
		["transient initial error", 1, 0, true],
		["transient final error", 0, 1, true],
		["persistent error", 0, Number.POSITIVE_INFINITY, false],
	] as const)(
		"only opens saved captions after verifying the live manifest (%s)",
		async (_, initialFailures, finalFailures, available) => {
			mocks.source = { type: "desktopSegments" };
			store(manifestKey, manifest);
			const spanish = makeSource("Hola");
			const saved = withSourceFingerprint(source, spanish);
			if (!saved) throw new Error("Missing saved translation");
			store(`${ownerId}/${videoId}/transcription.es.vtt`, saved);
			mocks.manifestReadFailures = initialFailures;
			mocks.beforeSourceRead.mockImplementationOnce(() => {
				mocks.manifestReadFailures = finalFailures;
			});
			const translateTranscript = await loadAction();

			const result = await translateTranscript(videoId, "es");
			expect(result.success).toBe(available);
			expect(result.translatedVtt).toBe(available ? spanish : undefined);
		},
	);

	it("withholds saved captions when the live manifest changes ahead of the job", async () => {
		mocks.source = { type: "desktopSegments" };
		mocks.manifestSha256 = originalHash;
		store(manifestKey, manifest);
		const saved = withSourceFingerprint(source, makeSource("Hola"));
		if (!saved) throw new Error("Missing saved translation");
		store(`${ownerId}/${videoId}/transcription.es.vtt`, saved);
		mocks.beforeSourceRead.mockImplementationOnce(() => {
			store(manifestKey, replacementManifest);
		});
		const translateTranscript = await loadAction();

		await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
			success: false,
			message: "Transcript changed during translation",
		});
	});

	it.each(["upload", "job"])(
		"discards a new translation when the manifest changes during %s",
		async (stage) => {
			mocks.source = { type: "desktopSegments" };
			mocks.manifestSha256 = originalHash;
			store(manifestKey, manifest);
			succeed();
			mocks.beforeSourceRead
				.mockReturnValueOnce(undefined)
				.mockImplementationOnce(() => {
					if (stage === "job") mocks.manifestSha256 = replacementHash;
					else store(manifestKey, replacementManifest);
				});
			const translateTranscript = await loadAction();

			await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
				success: false,
				message: "Transcript changed during translation",
			});
			expect([...mocks.objects.keys()]).toEqual([sourceKey, manifestKey]);
		},
	);

	it("opens the recipient's saved captions while the previous owner's translation is pending", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "Date"] });
		succeed();
		const finish = Promise.withResolvers<void>();
		mocks.generateText.mockImplementationOnce(
			async ({ prompt }: { prompt: string }) => {
				await finish.promise;
				return { text: translatedChunk(prompt), finishReason: "stop" };
			},
		);
		const translateTranscript = await loadAction();
		const previous = translateTranscript(videoId, "ja");
		await vi.runAllTimersAsync();
		expect(mocks.generateText).toHaveBeenCalledTimes(1);

		mocks.ownerId = "recipient";
		const japanese = makeSource("こんにちは");
		const saved = withSourceFingerprint(source, japanese);
		if (!saved) throw new Error("Missing saved translation");
		store(`recipient/${videoId}/transcription.vtt`, source);
		store(`recipient/${videoId}/transcription.ja.vtt`, saved);
		const recipient = translateTranscript(videoId, "ja");
		await vi.runAllTimersAsync();
		finish.resolve();
		await vi.runAllTimersAsync();

		await expect(previous).resolves.toMatchObject({ success: false });
		await expect(recipient).resolves.toMatchObject({
			success: true,
			translatedVtt: japanese,
		});
	});

	it.each(["with", "without"])(
		"rejects saved captions after a replacement during a read %s Original",
		async (original) => {
			if (original === "without") mocks.objects.delete(sourceKey);
			const saved = withSourceFingerprint(source, makeSource("Hola"));
			if (!saved) throw new Error("Missing saved translation");
			store(`${ownerId}/${videoId}/transcription.es.vtt`, saved);
			mocks.beforeSourceRead.mockImplementationOnce(() => {
				mocks.source = reuploadSource;
			});
			const translateTranscript = await loadAction();

			await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
				success: false,
			});
		},
	);

	it("discards new captions and releases the claim if the recheck fails", async () => {
		succeed();
		failSourceRecheck();
		const translateTranscript = await loadAction();

		await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
			success: false,
		});
		expect(mocks.generateText).toHaveBeenCalled();
		expect([...mocks.objects.keys()]).toEqual([sourceKey]);
	});

	it("releases the claim if a new recording has the same transcript", async () => {
		succeed();
		mocks.generateText.mockImplementationOnce(
			async ({ prompt }: { prompt: string }) => {
				mocks.source = reuploadSource;
				return { text: translatedChunk(prompt), finishReason: "stop" };
			},
		);
		const translateTranscript = await loadAction();

		await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
			success: false,
		});
		expect([...mocks.objects.keys()]).toEqual([sourceKey]);
	});

	it("keeps a late Drive translation out of a replacement recording", async () => {
		mocks.provider = "googleDrive";
		mocks.writtenAt = new Date("2026-12-01T10:01:00Z");
		const started = Promise.withResolvers<void>();
		const finish = Promise.withResolvers<void>();
		succeed();
		mocks.generateText.mockImplementationOnce(
			async ({ prompt }: { prompt: string }) => {
				started.resolve();
				await finish.promise;
				return { text: translatedChunk(prompt), finishReason: "stop" };
			},
		);
		const translateTranscript = await loadAction();
		const oldPass = translateTranscript(videoId, "ja");
		await started.promise;
		mocks.source = reuploadSource;
		store(sourceKey, makeSource("Replacement"));
		const replacement = await translateTranscript(videoId, "ja");
		expect(replacement.translatedVtt).toContain("ja Replacement line 0");
		finish.resolve();

		await expect(oldPass).resolves.toMatchObject({ success: false });
		mocks.objects.delete(sourceKey);
		mocks.aiConfigured = false;
		await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
			success: true,
			translatedVtt: replacement.translatedVtt,
		});
		mocks.source = nextReuploadSource;
		await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
			success: false,
		});
	});

	it("does not trust a previous recording's fingerprint just because Drive saved it late", async () => {
		mocks.provider = "googleDrive";
		mocks.source = reuploadSource;
		mocks.writtenAt = new Date("2026-12-01T10:01:00Z");
		const saved = withSourceFingerprint(source, makeSource("Hola"));
		if (!saved) throw new Error("Missing saved translation");
		store(`${ownerId}/${videoId}/transcription.es.vtt`, saved);
		store(sourceKey, " \t\r\n");
		const translateTranscript = await loadAction();

		await expect(translateTranscript(videoId, "es")).resolves.toMatchObject({
			success: false,
		});
		expect(mocks.generateText).not.toHaveBeenCalled();
	});

	it("renews its claim after every chunk", async () => {
		succeed();
		const translateTranscript = await loadAction();
		await translateTranscript(videoId, "ja");
		expect(mocks.claimWrites).toBe(chunkCount);
	});

	it("does not run the model again for a pair that just failed", async () => {
		fail();
		const translateTranscript = await loadAction();
		await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
			success: false,
		});
		const calls = mocks.generateText.mock.calls.length;
		expect(calls).toBeGreaterThan(0);

		const repeats = await Promise.all(
			Array.from({ length: 5 }, () => translateTranscript(videoId, "ja")),
		);
		expect(repeats.every((result) => !result.success)).toBe(true);
		expect(mocks.generateText).toHaveBeenCalledTimes(calls);

		const otherInstance = await loadAction();
		await expect(otherInstance(videoId, "ja")).resolves.toMatchObject({
			success: false,
		});
		expect(mocks.generateText).toHaveBeenCalledTimes(calls);
	});

	it("retries a failed pair once the retry window has passed", async () => {
		vi.useFakeTimers({ toFake: ["Date"] });
		vi.setSystemTime(new Date("2026-11-04T10:00:00Z"));
		fail();
		const translateTranscript = await loadAction();
		await translateTranscript(videoId, "ja");
		const calls = mocks.generateText.mock.calls.length;

		vi.setSystemTime(new Date("2026-11-04T10:30:00Z"));
		succeed();
		await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
			success: true,
		});
		expect(mocks.generateText).toHaveBeenCalledTimes(calls + chunkCount);
	});

	it("keeps other languages and edited transcripts translatable after a failure", async () => {
		fail();
		const translateTranscript = await loadAction();
		await translateTranscript(videoId, "ja");
		const calls = mocks.generateText.mock.calls.length;
		const failedMarker = mocks.objects.get(markerKey(source))?.body;
		expect(failedMarker).toContain('"failed"');

		succeed();
		await expect(translateTranscript(videoId, "fr")).resolves.toMatchObject({
			success: true,
		});
		expect(mocks.generateText).toHaveBeenCalledTimes(calls + chunkCount);

		const edited = makeSource("Edited");
		store(sourceKey, edited);
		await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
			success: true,
		});
		expect(mocks.generateText).toHaveBeenCalledTimes(calls + chunkCount * 2);
		expect(mocks.objects.get(markerKey(source))?.body).toBe(failedMarker);
		expect(mocks.objects.has(markerKey(edited))).toBe(false);
	});

	it("hands a request back while another instance is translating instead of starting another", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "Date"] });
		succeed();
		const runningInstance = await loadAction();
		let releaseModel = () => {};
		const modelGate = new Promise<void>((resolve) => {
			releaseModel = resolve;
		});
		mocks.generateText.mockImplementationOnce(
			async ({ prompt }: { prompt: string }) => {
				await modelGate;
				return { text: translatedChunk(prompt), finishReason: "stop" };
			},
		);
		const running = runningInstance(videoId, "ja");
		await vi.advanceTimersByTimeAsync(10);
		expect(mocks.generateText).toHaveBeenCalledTimes(1);

		const waitingInstance = await loadAction();
		let waitingResult: unknown;
		void waitingInstance(videoId, "ja").then((result) => {
			waitingResult = result;
		});
		await vi.advanceTimersByTimeAsync(25_000);
		expect(waitingResult).toEqual({
			success: false,
			inProgress: true,
			message: "Translation in progress",
		});
		expect(mocks.generateText).toHaveBeenCalledTimes(1);

		releaseModel();
		await vi.advanceTimersByTimeAsync(10_000);
		const first = await running;
		const retry = waitingInstance(videoId, "ja");
		await vi.advanceTimersByTimeAsync(10);

		expect(mocks.generateText).toHaveBeenCalledTimes(chunkCount);
		expect(first.success).toBe(true);
		await expect(retry).resolves.toMatchObject({
			success: true,
			translatedVtt: first.translatedVtt,
		});
	});

	it("waits on a deployed worker's source-only claim even with a desktop manifest", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "Date"] });
		mocks.source = { type: "desktopSegments" };
		mocks.manifestSha256 = originalHash;
		store(manifestKey, manifest);
		store(
			markerKey(source),
			JSON.stringify({
				state: "pending",
				source: sourceDigest(source),
				at: Date.now(),
			}),
		);
		succeed();
		const translateTranscript = await loadAction();
		mocks.storageReads = 0;
		let result: unknown;
		void translateTranscript(videoId, "ja").then((value) => {
			result = value;
		});
		await vi.advanceTimersByTimeAsync(25_000);

		expect(result).toEqual({
			success: false,
			inProgress: true,
			message: "Translation in progress",
		});
		expect(mocks.storageReads).toBeLessThanOrEqual(12);
		expect(mocks.generateText).not.toHaveBeenCalled();
	});

	it("hands back a request that joins a pass already running in this instance", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "Date"] });
		succeed();
		const translateTranscript = await loadAction();
		let releaseModel = () => {};
		const modelGate = new Promise<void>((resolve) => {
			releaseModel = resolve;
		});
		mocks.generateText.mockImplementationOnce(
			async ({ prompt }: { prompt: string }) => {
				await modelGate;
				return { text: translatedChunk(prompt), finishReason: "stop" };
			},
		);
		const running = translateTranscript(videoId, "ja");
		await vi.advanceTimersByTimeAsync(10);

		let joinedResult: unknown;
		void translateTranscript(videoId, "ja").then((result) => {
			joinedResult = result;
		});
		await vi.advanceTimersByTimeAsync(25_000);
		expect(joinedResult).toEqual({
			success: false,
			inProgress: true,
			message: "Translation in progress",
		});

		releaseModel();
		await vi.advanceTimersByTimeAsync(10_000);
		await expect(running).resolves.toMatchObject({ success: true });
		expect(mocks.generateText).toHaveBeenCalledTimes(chunkCount);
	});

	it("takes over a pass whose claim has expired", async () => {
		store(
			markerKey(source),
			JSON.stringify({
				state: "pending",
				source: sourceDigest(source),
				at: Date.now() - 6 * 60 * 1000,
			}),
		);
		succeed();
		const translateTranscript = await loadAction();
		await expect(translateTranscript(videoId, "ja")).resolves.toMatchObject({
			success: true,
		});
		expect(mocks.generateText).toHaveBeenCalledTimes(chunkCount);
		expect(markerKeys()).toEqual([]);
	});

	it("serves a translation stored by another instance just before its claim", async () => {
		const translated = translatedChunk(
			`VTT content to translate:\n\n${source}`,
		);
		const finishedElsewhere = withSourceFingerprint(source, translated);
		if (!finishedElsewhere) throw new Error("Missing stored translation");
		mocks.beforeMarkerRead = () => {
			store(`${ownerId}/${videoId}/transcription.ja.vtt`, finishedElsewhere);
		};
		succeed();
		const translateTranscript = await loadAction();

		await expect(translateTranscript(videoId, "ja")).resolves.toEqual({
			success: true,
			translatedVtt: translated,
			message: "Retrieved cached translation",
		});
		expect(mocks.generateText).not.toHaveBeenCalled();
		expect(markerKeys()).toEqual([]);
	});

	it("leaves an expired claim to a fresh request once it has waited too long", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "Date"] });
		store(
			markerKey(source),
			JSON.stringify({
				state: "pending",
				source: sourceDigest(source),
				at: Date.now() - 4 * 60 * 1000,
			}),
		);
		succeed();
		const waitingInstance = await loadAction();
		const waiting = waitingInstance(videoId, "ja");
		await vi.advanceTimersByTimeAsync(2 * 60 * 1000);

		await expect(waiting).resolves.toEqual({
			success: false,
			inProgress: true,
			message: "Translation in progress",
		});
		expect(mocks.generateText).not.toHaveBeenCalled();

		const freshRequest = await loadAction();
		const fresh = freshRequest(videoId, "ja");
		await vi.advanceTimersByTimeAsync(10_000);
		await expect(fresh).resolves.toMatchObject({ success: true });
		expect(mocks.generateText).toHaveBeenCalledTimes(chunkCount);
	});

	it("still translates when the storage cannot record claims", async () => {
		mocks.conditionalWritesSupported = false;
		succeed();
		const translateTranscript = await loadAction();
		const results = await Promise.all(
			Array.from({ length: 5 }, () => translateTranscript(videoId, "ja")),
		);
		expect(results.every((result) => result.success)).toBe(true);
		expect(mocks.generateText).toHaveBeenCalledTimes(chunkCount);
		expect(markerKeys()).toEqual([]);
	});

	it("still translates when the storage provider is not S3", async () => {
		mocks.provider = "googleDrive";
		succeed();
		const translateTranscript = await loadAction();
		const results = await Promise.all(
			Array.from({ length: 5 }, () => translateTranscript(videoId, "ja")),
		);
		expect(results.every((result) => result.success)).toBe(true);
		expect(mocks.generateText).toHaveBeenCalledTimes(chunkCount);
		expect(markerKeys()).toEqual([]);
	});

	it("keeps the request limit check ahead of any model call", async () => {
		succeed();
		mocks.isRateLimited.mockResolvedValueOnce(true);
		const translateTranscript = await loadAction();
		await expect(translateTranscript(videoId, "ja")).resolves.toEqual({
			success: false,
			rateLimited: true,
			message: "Too many requests",
		});
		expect(mocks.generateText).not.toHaveBeenCalled();
	});
});
