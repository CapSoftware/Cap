import { updateIfDefined } from "@cap/database";
import * as Db from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import { userIsPro } from "@cap/utils";
import {
	Database,
	makeCurrentUserLayer,
	provideOptionalAuth,
	Storage,
	VideosPolicy,
} from "@cap/web-backend";
import { Video } from "@cap/web-domain";
import { and, eq, sql } from "drizzle-orm";
import { Effect, Option, Schedule } from "effect";
import { Hono, type MiddlewareHandler } from "hono";
import { z } from "zod";
import { withAuth } from "@/app/api/utils";
import {
	invalidateReuploadedVideo,
	prepareDesktopReupload,
} from "@/lib/desktop-reupload";
import {
	assertDesktopReuploadTarget,
	browserSaveIdSchema,
	browserSaveIsCurrent,
	createDesktopReuploadKey,
	createDesktopReuploadToken,
	decodeDesktopReuploadToken,
	SupersededBrowserSaveError,
} from "@/lib/desktop-reupload-token";
import { parseRecorderCamera } from "@/lib/editor-default-style";
import { editorRequestOrigin } from "@/lib/editor-request-origin";
import { startFaststartRemux } from "@/lib/faststart-remux";
import { FREE_PLAN_DURATION_GRACE_SECONDS } from "@/lib/free-plan-duration";
import {
	measureFreePlanObject,
	runAfterResponse,
} from "@/lib/free-plan-measure-probe";
import { invalidateGoogleDriveStorageQuotaCache } from "@/lib/google-drive-storage-quota";
import {
	getMediaProcessingRejection,
	isNonMediaRawUploadKey,
	nonMediaUploadMessage,
	toCompletedUploadContentType,
	toStoredUploadContentType,
} from "@/lib/media-processing-policy";
import {
	PROGRESSIVE_PREFETCH_PARTS,
	PROGRESSIVE_PREFETCH_URL_EXPIRES_SECONDS,
	progressiveArm,
	progressivePrefetchKeys,
	progressivePrefetchToken,
	requestProgressivePrefetch,
} from "@/lib/progressive-processing";
import {
	queueVideoTranscription,
	shouldQueueTranscriptionAfterMultipartComplete,
} from "@/lib/queue-video-transcription";
import {
	hasCompleteRecordingParts,
	matchesCompletedRecordingParts,
} from "@/lib/recording-multipart-integrity";
import { onStudioSourcesComplete } from "@/lib/render-recording";
import { runPromise } from "@/lib/server";
import { startVideoProcessingWorkflow } from "@/lib/video-processing";
import { isWebStudioEnabledForEmail } from "@/lib/web-studio-rollout";
import { stringOrNumberOptional } from "@/utils/zod";
import { zValidator } from "@/utils/zod-validator";
import { hasDotSegment } from "../utils";
import {
	getAudioRecorderUploadKind,
	getMultipartFileKey,
	getSubpath,
	isCameraRecorderUpload,
	isDisplayRecorderUpload,
	isRawRecorderUpload,
	isStudioSourceUpload,
} from "./multipart-utils";

export const app = new Hono().use(withAuth);

const MEDIA_SERVER_PRESIGNED_GET_EXPIRES_SECONDS = 3 * 60 * 60;
const MEDIA_SERVER_PRESIGNED_PUT_EXPIRES_SECONDS = 3 * 60 * 60;

const runPromiseAnyEnv = runPromise as <A, E>(
	effect: Effect.Effect<A, E, unknown>,
) => Promise<A>;

const isRecord = (value: unknown): value is Record<string, unknown> =>
	typeof value === "object" && value !== null && !Array.isArray(value);

// A screen upload becomes the Studio display source unless the video already
// has sources from another screen file.
const canRetainDisplaySource = (metadata: unknown, fileKey: string) => {
	const editorSources = isRecord(metadata) ? metadata.editorSources : null;
	if (!isRecord(editorSources)) return true;
	const display = editorSources.display;
	return isRecord(display) && display.key === fileKey;
};

const abortRequestSchema = z
	.object({
		uploadId: z.string(),
	})
	.and(
		z.union([
			z.object({ videoId: z.string(), subpath: z.string().optional() }),
			// deprecated
			z.object({ fileKey: z.string() }),
		]),
	);

type AbortRequestInput = z.input<typeof abortRequestSchema>;

type AbortValidatorInput = {
	in: { json: AbortRequestInput };
	out: { json: z.output<typeof abortRequestSchema> };
};

const abortRequestValidator = zValidator(
	"json",
	abortRequestSchema,
) as MiddlewareHandler<Record<string, never>, "/abort", AbortValidatorInput>;

app.post(
	"/initiate",
	zValidator(
		"json",
		z
			.object({
				contentType: z.string(),
				replaceExisting: z.boolean().optional(),
				browserSaveId: browserSaveIdSchema.optional(),
			})
			.and(
				z.union([
					z.object({ videoId: z.string(), subpath: z.string().optional() }),
					// deprecated
					z.object({ fileKey: z.string() }),
				]),
			),
	),
	async (c) => {
		const { contentType, replaceExisting, browserSaveId, ...body } =
			c.req.valid("json");
		const user = c.get("user");

		const fileKey = getMultipartFileKey(user.id, body);
		if (hasDotSegment(fileKey)) {
			return c.json({ error: "Invalid file path" }, 400);
		}
		if (isNonMediaRawUploadKey(fileKey)) {
			return c.json({ error: nonMediaUploadMessage }, 400);
		}

		const videoIdFromFileKey = fileKey.split("/")[1];
		const videoIdRaw = "videoId" in body ? body.videoId : videoIdFromFileKey;
		if (!videoIdRaw) return c.text("Video id not found", 400);
		const videoId = Video.VideoId.make(videoIdRaw);

		if (replaceExisting) {
			if ((getSubpath(body) ?? "result.mp4") !== "result.mp4") {
				return c.json(
					{ error: "Replacement uploads must target a recording" },
					400,
				);
			}
			return Effect.gen(function* () {
				const policy = yield* VideosPolicy;
				const db = yield* Database;
				const owned = yield* policy.getOwnedById(videoId);
				if (Option.isNone(owned))
					return c.json({ error: "Video not found" }, 404);
				const [video] = owned.value;
				if (
					browserSaveId !== undefined &&
					!browserSaveIsCurrent(browserSaveId, Option.getOrNull(video.metadata))
				) {
					return c.json(
						{
							error: new SupersededBrowserSaveError().message,
							code: "SAVE_SUPERSEDED",
						},
						409,
					);
				}
				const [bucket] = yield* Storage.getAccessForVideo(video, {
					resolvePublishedOutput: false,
				});
				const outputKey = createDesktopReuploadKey(video);
				const result = yield* bucket.multipart.create(outputKey, {
					ContentType: toStoredUploadContentType(contentType || "video/mp4"),
					CacheControl: "public, max-age=31536000, immutable",
					Metadata: { userId: user.id, source: "cap-desktop-reupload" },
				});
				if (!result.UploadId)
					return yield* Effect.fail(new Error("No upload ID returned"));
				const backendUploadId = result.UploadId;
				const uploadId = yield* Effect.gen(function* () {
					const token = yield* Effect.try(() =>
						createDesktopReuploadToken(video, {
							uploadId: backendUploadId,
							provider: bucket.provider,
							outputKey,
							browserSaveId,
						}),
					);
					const state = {
						mode: "multipart" as const,
						rawFileKey: outputKey,
						uploaded: 0,
						total: 0,
						phase: "uploading" as const,
						processingProgress: 0,
						processingMessage: null,
						processingError: null,
						startedAt: new Date(),
						updatedAt: new Date(),
					};
					yield* db.use((db) =>
						db
							.insert(Db.videoUploads)
							.values({ videoId, ...state })
							.onDuplicateKeyUpdate({ set: state }),
					);
					return token;
				}).pipe(
					Effect.onError(() =>
						bucket.multipart
							.abort(outputKey, backendUploadId)
							.pipe(Effect.ignore),
					),
				);
				return c.json({ uploadId, provider: bucket.provider });
			}).pipe(
				Effect.catchAll(() =>
					Effect.succeed(
						c.json({ error: "Could not initiate replacement upload" }, 500),
					),
				),
				Effect.provide(makeCurrentUserLayer(user)),
				provideOptionalAuth,
				runPromiseAnyEnv,
			);
		}

		const sourceSidecarUpload = isStudioSourceUpload(getSubpath(body) ?? "");
		if (sourceSidecarUpload && !isWebStudioEnabledForEmail(user.email)) {
			return c.json({ error: "Studio recording is not available" }, 403);
		}
		const resp = await Effect.gen(function* () {
			const policy = yield* VideosPolicy;
			const db = yield* Database;

			const video = yield* policy.getOwnedById(videoId);
			if (Option.isNone(video)) return yield* new Video.NotFoundError();

			if (!sourceSidecarUpload) {
				yield* db.use((db) =>
					db
						.insert(Db.videoUploads)
						.values({
							videoId: video.value[0].id,
							mode: "multipart",
						})
						.onDuplicateKeyUpdate({
							set: {
								mode: "multipart",
								rawFileKey: null,
								updatedAt: new Date(),
							},
						}),
				);
			}
		}).pipe(
			Effect.tapError(Effect.logError),
			Effect.catchAll((e) => {
				if (e._tag === "VideoNotFoundError")
					return Effect.succeed<Response>(c.text("Video not found", 404));

				return Effect.succeed<Response>(
					c.json({ error: "Error initiating multipart upload" }, 500),
				);
			}),
			Effect.provide(makeCurrentUserLayer(user)),
			provideOptionalAuth,
			runPromiseAnyEnv,
		);
		if (resp) return resp;

		try {
			try {
				const uploadId = await Effect.gen(function* () {
					const policy = yield* VideosPolicy;
					const maybeVideo = yield* policy.getOwnedById(videoId);
					if (Option.isNone(maybeVideo)) {
						return yield* new Video.NotFoundError();
					}
					const [video] = maybeVideo.value;
					const [bucket] = yield* Storage.getAccessForVideo(video);

					const finalContentType = toStoredUploadContentType(
						contentType || "video/mp4",
					);
					console.log(
						`Creating multipart upload in bucket: ${bucket.bucketName}, content-type: ${finalContentType}, key: ${fileKey}`,
					);

					const { UploadId } = yield* bucket.multipart.create(fileKey, {
						ContentType: finalContentType,
						Metadata: {
							userId: user.id,
							source: "cap-multipart-upload",
						},
						CacheControl: "max-age=31536000",
					});

					if (!UploadId) {
						throw new Error("No UploadId returned from S3");
					}

					console.log(
						`Successfully initiated multipart upload with ID: ${UploadId}`,
					);
					console.log(
						`Upload details: Bucket=${bucket.bucketName}, Key=${fileKey}, ContentType=${finalContentType}`,
					);

					const subpath = getSubpath(body);
					const readPartUrl = bucket.multipart.getPresignedReadPartUrl;
					if (
						subpath &&
						isRawRecorderUpload(subpath) &&
						readPartUrl &&
						bucket.provider === "s3" &&
						Option.isNone(video.bucketId) &&
						Option.isNone(video.storageIntegrationId) &&
						progressiveArm(video.id) === "prefetch"
					) {
						const keys = progressivePrefetchKeys(
							user.id,
							video.id,
							progressivePrefetchToken(UploadId),
						);
						const signing = {
							expiresIn: PROGRESSIVE_PREFETCH_URL_EXPIRES_SECONDS,
						};
						const prefetchUrls = Effect.all({
							partUrls: Effect.forEach(
								Array.from(
									{ length: PROGRESSIVE_PREFETCH_PARTS },
									(_, index) => index + 1,
								),
								(partNumber) =>
									readPartUrl(fileKey, UploadId, partNumber, signing),
								{ concurrency: 16 },
							),
							outputPresignedUrl: bucket.getInternalPresignedPutUrl(
								keys.output,
								{ ContentType: "video/mp4" },
								signing,
							),
							manifestPresignedUrl: bucket.getInternalPresignedPutUrl(
								keys.manifest,
								{ ContentType: "application/json" },
								signing,
							),
						});
						runAfterResponse(() =>
							runPromiseAnyEnv(prefetchUrls)
								.then((urls) =>
									requestProgressivePrefetch({
										videoId: video.id,
										userId: user.id,
										inputExtension: `.${subpath.slice("raw-upload.".length)}`,
										...urls,
									}),
								)
								.catch((error: unknown) => {
									console.warn("Progressive prefetch did not start", {
										videoId: video.id,
										error,
									});
								}),
						);
					}

					return { uploadId: UploadId, provider: bucket.provider };
				}).pipe(
					Effect.provide(makeCurrentUserLayer(user)),
					provideOptionalAuth,
					runPromiseAnyEnv,
				);

				return c.json(uploadId);
			} catch (s3Error) {
				console.error("S3 operation failed:", s3Error);
				throw new Error(
					`S3 operation failed: ${
						s3Error instanceof Error ? s3Error.message : "Unknown error"
					}`,
				);
			}
		} catch (error) {
			console.error("Error initiating multipart upload", error);
			return c.json(
				{
					error: "Error initiating multipart upload",
					details: error instanceof Error ? error.message : String(error),
				},
				500,
			);
		}
	},
);

app.post(
	"/presign-part",
	zValidator(
		"json",
		z
			.object({
				uploadId: z.string(),
				partNumber: z.number(),
				// deprecated
				md5Sum: z.string().optional(),
			})
			.and(
				z.union([
					z.object({ videoId: z.string(), subpath: z.string().optional() }),
					// deprecated
					z.object({ fileKey: z.string() }),
				]),
			),
	),
	async (c) => {
		const { uploadId, partNumber, ...body } = c.req.valid("json");
		const user = c.get("user");

		const fileKey = getMultipartFileKey(user.id, body);

		try {
			try {
				const presignedUrl = await Effect.gen(function* () {
					const videoIdFromFileKey = fileKey.split("/")[1];
					const videoIdRaw =
						"videoId" in body ? body.videoId : videoIdFromFileKey;
					if (!videoIdRaw) throw new Error("Video id not found");
					const videoId = Video.VideoId.make(videoIdRaw);
					const policy = yield* VideosPolicy;
					const maybeVideo = yield* policy.getOwnedById(videoId);
					if (Option.isNone(maybeVideo)) {
						return yield* new Video.NotFoundError();
					}
					const [video] = maybeVideo.value;
					const replacement = yield* Effect.try(() =>
						decodeDesktopReuploadToken(uploadId),
					);
					const [bucket] = yield* replacement
						? Storage.getAccessForVideo(video, {
								resolvePublishedOutput: false,
							})
						: Storage.getAccessForVideo(video);
					if (replacement) {
						yield* Effect.try(() =>
							assertDesktopReuploadTarget(
								replacement,
								video,
								fileKey,
								bucket.provider,
							),
						);
						yield* Effect.try(() => {
							if (video.source.outputKey === replacement.outputKey) {
								throw new Error("Replacement upload is already complete");
							}
						});
					}

					console.log(`Getting presigned URL for multipart part ${partNumber}`);

					const presignedUrl =
						yield* bucket.multipart.getPresignedUploadPartUrl(
							replacement?.outputKey ?? fileKey,
							replacement?.uploadId ?? uploadId,
							partNumber,
							{ ContentMD5: body.md5Sum },
						);

					return { presignedUrl, provider: bucket.provider };
				}).pipe(
					Effect.catchTag("VideoNotFoundError", () =>
						Effect.succeed(
							c.json(
								{ error: "Video not found", code: "VIDEO_NOT_FOUND" },
								404,
							),
						),
					),
					Effect.catchTag("PolicyDenied", () =>
						Effect.succeed(
							c.json(
								{ error: "Video not found", code: "VIDEO_NOT_FOUND" },
								404,
							),
						),
					),
					Effect.provide(makeCurrentUserLayer(user)),
					provideOptionalAuth,
					runPromiseAnyEnv,
				);

				return presignedUrl instanceof Response
					? presignedUrl
					: c.json(presignedUrl);
			} catch (s3Error) {
				console.error("S3 operation failed:", s3Error);
				throw new Error(
					`S3 operation failed: ${
						s3Error instanceof Error ? s3Error.message : "Unknown error"
					}`,
				);
			}
		} catch (error) {
			console.error("Error creating presigned URL for part", error);
			return c.json(
				{
					error: "Error creating presigned URL for part",
					details: error instanceof Error ? error.message : String(error),
				},
				500,
			);
		}
	},
);

app.post(
	"/complete",
	zValidator(
		"json",
		z
			.object({
				uploadId: z.string(),
				parts: z.array(
					z.object({
						partNumber: z.number(),
						etag: z.string(),
						size: z.number(),
					}),
				),
				durationInSecs: stringOrNumberOptional,
				width: stringOrNumberOptional,
				height: stringOrNumberOptional,
				fps: stringOrNumberOptional,
				screenSubpath: z.string().optional(),
				cameraOffsetMs: z.number().finite().optional(),
				audioOffsetMs: z.number().finite().optional(),
				recorderCamera: z.unknown().optional(),
				replaceExisting: z.boolean().optional(),
			})
			.and(
				z.union([
					z.object({ videoId: z.string(), subpath: z.string().optional() }),
					// deprecated
					z.object({ fileKey: z.string() }),
				]),
			),
	),
	(c) => {
		const { uploadId, parts, ...body } = c.req.valid("json");
		const user = c.get("user");

		return Effect.gen(function* () {
			const policy = yield* VideosPolicy;
			const db = yield* Database;

			const fileKey = getMultipartFileKey(user.id, body);
			const subpath = getSubpath(body) ?? "result.mp4";
			const replacesVideo =
				body.replaceExisting === true && subpath === "result.mp4";

			const videoIdFromFileKey = fileKey.split("/")[1];
			const videoIdRaw = "videoId" in body ? body.videoId : videoIdFromFileKey;
			if (!videoIdRaw) return c.text("Video id not found", 400);
			const videoId = Video.VideoId.make(videoIdRaw);

			const maybeVideo = yield* policy.getOwnedById(videoId);
			if (Option.isNone(maybeVideo)) {
				c.status(404);
				return c.text(`Video '${encodeURIComponent(videoId)}' not found`);
			}
			const [video] = maybeVideo.value;
			if (isRawRecorderUpload(subpath) && !hasCompleteRecordingParts(parts)) {
				return c.json(
					{ error: "Recording parts are incomplete or invalid" },
					400,
				);
			}
			const replacement = yield* Effect.try(() =>
				decodeDesktopReuploadToken(uploadId),
			);
			if (replacesVideo && !replacement) {
				return c.json(
					{
						error:
							"Restart this replacement upload to preserve the existing recording",
						code: "REPLACEMENT_RESTART_REQUIRED",
					},
					409,
				);
			}

			// Server-side backstop for the free-plan recording cap. First-party
			// recorders always report durationInSecs and self-stop at the limit
			// (the grace covers stop/finalize latency). For free-plan orgs a raw
			// recorder upload must report a duration, and any reported duration
			// over the limit is rejected regardless of subpath — renaming the
			// subpath alone does not skip the gate. The duration is still
			// client-reported, so raw recorder uploads are measured again when
			// they are processed (lib/free-plan-duration.ts). Gated on the org
			// owner's plan to match the recorder bootstrap.
			const reportedDuration =
				typeof body.durationInSecs === "number" ? body.durationInSecs : null;
			const sourceSidecarUpload = isStudioSourceUpload(subpath);
			if (sourceSidecarUpload && !isWebStudioEnabledForEmail(user.email)) {
				return c.json({ error: "Studio recording is not available" }, 403);
			}
			const missingRequiredDuration =
				(isRawRecorderUpload(subpath) || sourceSidecarUpload) &&
				reportedDuration === null;
			const exceedsFreePlanLimit =
				reportedDuration !== null &&
				reportedDuration >
					Video.FREE_PLAN_MAX_RECORDING_SECONDS +
						FREE_PLAN_DURATION_GRACE_SECONDS;

			if (missingRequiredDuration || exceedsFreePlanLimit) {
				const [orgOwner] = yield* db.use((db) =>
					db
						.select({
							stripeSubscriptionStatus: Db.users.stripeSubscriptionStatus,
							thirdPartyStripeSubscriptionId:
								Db.users.thirdPartyStripeSubscriptionId,
						})
						.from(Db.organizations)
						.innerJoin(Db.users, eq(Db.organizations.ownerId, Db.users.id))
						.where(eq(Db.organizations.id, video.orgId))
						.limit(1),
				);

				if (!userIsPro(orgOwner)) {
					// The uploaded parts must not linger as incomplete-MPU storage
					// (S3 bills them until the upload is aborted), and the stale
					// videoUploads row would otherwise keep the video in a phantom
					// "uploading" state. Cleanup is best-effort: the 403 stands
					// either way.
					yield* Effect.gen(function* () {
						const [bucket] = yield* Storage.getAccessForVideo(
							video,
							replacement ? { resolvePublishedOutput: false } : undefined,
						);
						if (replacement) {
							yield* Effect.try(() =>
								assertDesktopReuploadTarget(
									replacement,
									video,
									fileKey,
									bucket.provider,
								),
							);
							yield* db.use((db) =>
								db
									.delete(Db.videoUploads)
									.where(
										and(
											eq(Db.videoUploads.videoId, videoId),
											eq(Db.videoUploads.rawFileKey, replacement.outputKey),
										),
									),
							);
							if (bucket.provider === "s3")
								yield* bucket.multipart.abort(
									replacement.outputKey,
									replacement.uploadId,
								);
						} else {
							yield* bucket.multipart.abort(fileKey, uploadId);
							if (!sourceSidecarUpload) {
								yield* db.use((db) =>
									db
										.delete(Db.videoUploads)
										.where(eq(Db.videoUploads.videoId, videoId)),
								);
							}
						}
					}).pipe(
						Effect.catchAll(() =>
							Effect.logError(
								"Failed to clean up rejected free-plan multipart upload",
							),
						),
					);

					c.status(403);
					return c.text(
						reportedDuration === null
							? "Recording duration is required to complete a free plan upload."
							: "Recording exceeds the free plan duration limit. Upgrade to Cap Pro to upload longer recordings.",
					);
				}
			}

			if (sourceSidecarUpload) {
				const cameraSourceUpload = isCameraRecorderUpload(subpath);
				const sourceKind = cameraSourceUpload
					? "camera"
					: getAudioRecorderUploadKind(subpath);
				if (sourceKind === null) {
					return c.json({ error: "Invalid editor recording source" }, 400);
				}
				const screenSubpath = body.screenSubpath;
				const sourceOffsetMs = cameraSourceUpload
					? body.cameraOffsetMs
					: body.audioOffsetMs;
				const recorderCamera =
					cameraSourceUpload && body.recorderCamera !== undefined
						? parseRecorderCamera(body.recorderCamera)
						: null;
				if (
					body.replaceExisting ||
					!screenSubpath ||
					!isDisplayRecorderUpload(screenSubpath) ||
					typeof sourceOffsetMs !== "number" ||
					Math.abs(sourceOffsetMs) > 30_000 ||
					(body.recorderCamera !== undefined && !recorderCamera)
				) {
					return c.json({ error: "Invalid editor recording source" }, 400);
				}

				return yield* Effect.gen(function* () {
					const [bucket] = yield* Storage.getAccessForVideo(video, {
						resolvePublishedOutput: false,
					});
					const orderedParts = [...parts].sort(
						(left, right) => left.partNumber - right.partNumber,
					);
					const totalSize = orderedParts.reduce(
						(total, part) => total + part.size,
						0,
					);
					if (
						totalSize <= 0 ||
						!orderedParts.every(
							(part, index) => part.partNumber === index + 1 && part.size > 0,
						)
					) {
						return c.json(
							{ error: "Invalid recording source upload parts" },
							400,
						);
					}

					const verifyObject = bucket.headObject(fileKey).pipe(
						Effect.filterOrFail(
							(head) => head.ContentLength === totalSize,
							() =>
								new Error(
									"Recording source size does not match uploaded parts",
								),
						),
						Effect.retry({
							times: 3,
							schedule: Schedule.exponential("50 millis"),
						}),
					);
					const result = yield* bucket.multipart
						.complete(fileKey, uploadId, {
							MultipartUpload: {
								Parts: orderedParts.map((part) => ({
									PartNumber: part.partNumber,
									ETag: part.etag,
								})),
							},
							...(bucket.provider === "googleDrive"
								? { MpuObjectSize: totalSize }
								: {}),
						})
						.pipe(
							Effect.catchAll((error) =>
								verifyObject.pipe(Effect.catchAll(() => Effect.fail(error))),
							),
						);
					const head = yield* verifyObject;
					const contentType = `${cameraSourceUpload ? "video" : "audio"}/${subpath.endsWith(".webm") ? "webm" : "mp4"}`;
					const cameraFps = Number(body.fps);
					const screenContentType = screenSubpath.endsWith(".webm")
						? "video/webm"
						: "video/mp4";
					const sourcePatch = JSON.stringify({
						editorSources: {
							version: 1,
							display: {
								key: `${user.id}/${videoId}/${screenSubpath}`,
								contentType: screenContentType,
							},
							[sourceKind]: {
								key: fileKey,
								contentType,
								size: totalSize,
								...(cameraSourceUpload &&
								Number.isInteger(cameraFps) &&
								cameraFps > 0 &&
								cameraFps <= 120
									? { fps: cameraFps }
									: {}),
								objectIdentity: head.ETag ?? result.ETag ?? null,
								offsetMs: sourceOffsetMs,
							},
						},
						...(recorderCamera ? { recorderCamera } : {}),
					});
					yield* db.use((db) =>
						db
							.update(Db.videos)
							.set({
								metadata: sql`JSON_MERGE_PATCH(COALESCE(${Db.videos.metadata}, JSON_OBJECT()), ${sourcePatch})`,
							})
							.where(
								and(eq(Db.videos.id, videoId), eq(Db.videos.ownerId, user.id)),
							),
					);
					yield* Effect.promise(() =>
						onStudioSourcesComplete({
							videoId,
							key: fileKey,
							origin:
								editorRequestOrigin(c.req.url, c.req.header("origin")) ??
								new URL(c.req.url).origin,
						}),
					);
					return c.json({
						success: true,
						fileKey,
						objectIdentity: head.ETag ?? result.ETag ?? null,
						processingStarted: false,
					});
				}).pipe(
					Effect.catchAll((error) =>
						Effect.logError(
							"Could not complete recording source upload",
							error,
						).pipe(
							Effect.map(() =>
								c.json(
									{ error: "Could not complete recording source upload" },
									500,
								),
							),
						),
					),
				);
			}

			if (replacement) {
				return yield* Effect.gen(function* () {
					yield* Effect.try(() =>
						assertDesktopReuploadTarget(replacement, video, fileKey),
					);
					const [bucket] = yield* Storage.getAccessForVideo(video, {
						resolvePublishedOutput: false,
					});
					yield* Effect.try(() =>
						assertDesktopReuploadTarget(
							replacement,
							video,
							fileKey,
							bucket.provider,
						),
					);
					const outputKey = replacement.outputKey;
					const totalSize = parts.reduce((total, part) => total + part.size, 0);
					const verify = bucket.headObject(outputKey).pipe(
						Effect.filterOrFail(
							(head) => totalSize > 0 && head.ContentLength === totalSize,
							() => new Error("Replacement video could not be verified"),
						),
					);
					if (video.source.outputKey === outputKey) {
						const head = yield* verify;
						return c.json({
							success: true,
							fileKey: outputKey,
							objectIdentity: head.ETag,
						});
					}
					yield* bucket.multipart
						.complete(outputKey, replacement.uploadId, {
							MultipartUpload: {
								Parts: [...parts]
									.sort((a, b) => a.partNumber - b.partNumber)
									.map((part) => ({
										PartNumber: part.partNumber,
										ETag: part.etag,
									})),
							},
							...(bucket.provider === "googleDrive"
								? { MpuObjectSize: totalSize }
								: {}),
						})
						.pipe(
							Effect.catchAll((error) =>
								verify.pipe(Effect.catchAll(() => Effect.fail(error))),
							),
						);
					const head = yield* verify;
					yield* db.use((db) =>
						db.transaction(async (tx) => {
							const publication = await prepareDesktopReupload(
								tx,
								video,
								replacement,
							);
							if (!publication) return;
							await tx
								.update(Db.videos)
								.set({
									...publication,
									duration: updateIfDefined(
										body.durationInSecs,
										Db.videos.duration,
									),
									width: updateIfDefined(body.width, Db.videos.width),
									height: updateIfDefined(body.height, Db.videos.height),
									fps: updateIfDefined(body.fps, Db.videos.fps),
								})
								.where(
									and(
										eq(Db.videos.id, videoId),
										eq(Db.videos.ownerId, user.id),
									),
								);
							await tx
								.delete(Db.videoUploads)
								.where(
									and(
										eq(Db.videoUploads.videoId, videoId),
										eq(Db.videoUploads.rawFileKey, outputKey),
									),
								);
						}),
					);
					yield* Effect.tryPromise(() =>
						invalidateGoogleDriveStorageQuotaCache(
							Option.getOrNull(video.storageIntegrationId),
						),
					).pipe(Effect.catchAll(Effect.logWarning));
					// Storage resolves outputKey before signing playback URLs; only canonical derived assets need invalidation.
					yield* Effect.tryPromise(() => invalidateReuploadedVideo(video)).pipe(
						Effect.catchAll((error) =>
							Effect.logWarning(
								"Could not refresh derived recording assets; playback uses the new immutable output",
								error,
							),
						),
					);
					if (
						shouldQueueTranscriptionAfterMultipartComplete(
							video.source.type,
							false,
						)
					) {
						yield* Effect.tryPromise(() =>
							queueVideoTranscription(videoId),
						).pipe(Effect.catchAll(Effect.logWarning));
					}
					runAfterResponse(() =>
						measureFreePlanObject(videoId, outputKey, {
							anyAge: true,
							fresh: true,
							identity: head.ETag,
						}),
					);
					return c.json({
						success: true,
						fileKey: outputKey,
						objectIdentity: head.ETag,
					});
				}).pipe(
					Effect.catchAll((error) =>
						Effect.succeed(
							error instanceof Error &&
								error.cause instanceof SupersededBrowserSaveError
								? c.json(
										{ error: error.cause.message, code: "SAVE_SUPERSEDED" },
										409,
									)
								: c.json(
										{ error: "Could not publish replacement recording" },
										500,
									),
						),
					),
				);
			}

			return yield* Effect.gen(function* () {
				const [bucket] = yield* Storage.getAccessForVideo(video, {
					resolvePublishedOutput: false,
				});

				const { result, formattedParts } = yield* Effect.gen(function* () {
					console.log(
						`Completing multipart upload ${uploadId} with ${parts.length} parts for key: ${fileKey}`,
					);

					const totalSize = parts.reduce((acc, part) => acc + part.size, 0);
					console.log(`Total size of all parts: ${totalSize} bytes`);

					const sortedParts = [...parts].sort(
						(a, b) => a.partNumber - b.partNumber,
					);

					const sequentialCheck = sortedParts.every(
						(part, index) => part.partNumber === index + 1,
					);

					if (!sequentialCheck) {
						console.warn(
							"WARNING: Part numbers are not sequential! This may cause issues with the assembled file.",
						);
					}

					const formattedParts = sortedParts.map((part) => ({
						PartNumber: part.partNumber,
						ETag: part.etag,
					}));

					console.log(
						"Sending to S3:",
						JSON.stringify(
							{
								Bucket: bucket.bucketName,
								Key: fileKey,
								UploadId: uploadId,
								Parts: formattedParts,
							},
							null,
							2,
						),
					);

					const result = yield* bucket.multipart
						.complete(fileKey, uploadId, {
							MultipartUpload: {
								Parts: formattedParts,
							},
							...(bucket.provider === "googleDrive"
								? { MpuObjectSize: totalSize }
								: {}),
						})
						.pipe(
							Effect.catchAll((error) => {
								if (!isRawRecorderUpload(subpath) || bucket.provider !== "s3")
									return Effect.fail(error);
								// A lost completion response can leave no multipart session. Match
								// the stored object to every submitted part before acknowledging it.
								return bucket.headObject(fileKey).pipe(
									Effect.flatMap((head) =>
										matchesCompletedRecordingParts(head, sortedParts)
											? Effect.succeed({
													ETag: head.ETag,
													Location: undefined,
												})
											: Effect.fail(error),
									),
								);
							}),
						);
					yield* Effect.promise(() =>
						invalidateGoogleDriveStorageQuotaCache(
							Option.getOrNull(video.storageIntegrationId),
						),
					);

					return { result, formattedParts };
				});

				return yield* Effect.gen(function* () {
					let objectIdentity = result.ETag;
					console.log(
						`Multipart upload completed successfully: ${
							result.Location || "no location"
						}`,
					);
					console.log(`Complete response: ${JSON.stringify(result, null, 2)}`);

					let storedContentType: string | undefined;
					yield* bucket.headObject(fileKey).pipe(
						Effect.tap((head) =>
							isRawRecorderUpload(subpath) &&
							head.ContentLength !==
								parts.reduce((total, part) => total + part.size, 0)
								? Effect.fail(
										new Error(
											"Uploaded recording size does not match its parts",
										),
									)
								: Effect.void,
						),
						Effect.tap((head) =>
							(replacesVideo || isRawRecorderUpload(subpath)) &&
							(!head.ContentLength ||
								(result.ETag && head.ETag !== result.ETag))
								? Effect.fail(
										new Error("Reuploaded video could not be verified"),
									)
								: Effect.void,
						),
						Effect.tap((headResult) => {
							storedContentType = headResult.ContentType;
							return Effect.log(
								`Object verification successful: ContentType=${headResult.ContentType}, ContentLength=${headResult.ContentLength}`,
							);
						}),
						Effect.retry({
							times: 3,
							schedule: Schedule.exponential("50 millis"),
						}),
						Effect.catchAll((headError) =>
							replacesVideo || isRawRecorderUpload(subpath)
								? Effect.fail(headError)
								: Effect.logError(
										`Warning: Unable to verify object: ${headError}`,
									),
						),
					);

					if (isRawRecorderUpload(subpath)) {
						const retainDisplaySource =
							isDisplayRecorderUpload(subpath) &&
							isWebStudioEnabledForEmail(user.email) &&
							canRetainDisplaySource(Option.getOrNull(video.metadata), fileKey);
						const totalSize = parts.reduce(
							(total, part) => total + part.size,
							0,
						);
						const sourceHead = retainDisplaySource
							? yield* bucket.headObject(fileKey).pipe(
									Effect.filterOrFail(
										(head) => totalSize > 0 && head.ContentLength === totalSize,
										() =>
											new Error("Display source size does not match upload"),
									),
									Effect.retry({
										times: 3,
										schedule: Schedule.exponential("50 millis"),
									}),
								)
							: null;
						const sourcePatch = JSON.stringify({
							editorSources: {
								version: 1,
								display: {
									key: fileKey,
									contentType: subpath.endsWith(".webm")
										? "video/webm"
										: "video/mp4",
									size: totalSize,
									...(Number.isInteger(Number(body.fps)) &&
									Number(body.fps) > 0 &&
									Number(body.fps) <= 120
										? { fps: Number(body.fps) }
										: {}),
									objectIdentity: sourceHead?.ETag ?? result.ETag ?? null,
								},
							},
						});
						yield* db.use((db) =>
							db
								.update(Db.videos)
								.set({
									duration: updateIfDefined(
										body.durationInSecs,
										Db.videos.duration,
									),
									width: updateIfDefined(body.width, Db.videos.width),
									height: updateIfDefined(body.height, Db.videos.height),
									fps: updateIfDefined(body.fps, Db.videos.fps),
									...(retainDisplaySource
										? {
												metadata: sql`JSON_MERGE_PATCH(COALESCE(${Db.videos.metadata}, JSON_OBJECT()), ${sourcePatch})`,
											}
										: {}),
								})
								.where(
									and(
										eq(Db.videos.id, Video.VideoId.make(videoId)),
										eq(Db.videos.ownerId, user.id),
									),
								),
						);

						const processingStarted = yield* Effect.tryPromise(() =>
							startVideoProcessingWorkflow({
								videoId: Video.VideoId.make(videoId),
								userId: user.id,
								rawFileKey: fileKey,
								bucketId: Option.getOrNull(video.bucketId),
								processingMessage: "Starting video processing...",
								startFailureMessage:
									"Video uploaded, but processing could not start.",
								mode: "multipart",
								prefetchToken: progressivePrefetchToken(uploadId),
							}),
						).pipe(
							Effect.map(() => true),
							Effect.catchAll((error) =>
								Effect.logError(
									"Failed to start video processing workflow after raw upload completion",
									error,
								).pipe(Effect.map(() => false)),
							),
						);

						if (retainDisplaySource) {
							yield* Effect.promise(() =>
								onStudioSourcesComplete({
									videoId,
									key: fileKey,
									origin:
										editorRequestOrigin(c.req.url, c.req.header("origin")) ??
										new URL(c.req.url).origin,
								}),
							);
						}
						runAfterResponse(() =>
							measureFreePlanObject(Video.VideoId.make(videoId), fileKey, {
								anyAge: true,
								fresh: true,
								identity: objectIdentity,
							}),
						);

						return c.json({
							location: result.Location,
							objectIdentity,
							success: true,
							fileKey,
							processingStarted,
						});
					}

					if (bucket.provider === "s3") {
						console.log(
							"Performing metadata fix by copying the object to itself...",
						);

						yield* bucket
							.copyObject(`${bucket.bucketName}/${fileKey}`, fileKey, {
								ContentType: toCompletedUploadContentType(
									fileKey,
									storedContentType,
								),
								MetadataDirective: "REPLACE",
								...(result.ETag ? { CopySourceIfMatch: result.ETag } : {}),
							})
							.pipe(
								Effect.tap((copyResult) => {
									objectIdentity = copyResult.CopyObjectResult?.ETag;
									return Effect.log(
										"Copy for metadata fix successful:",
										copyResult,
									);
								}),
								Effect.catchAll((e) =>
									Effect.logError(
										"Warning: Failed to copy object to fix metadata:",
										e,
									),
								),
								Effect.retry({
									times: 3,
									schedule: Schedule.exponential("50 millis"),
								}),
							);
					}

					yield* db.use((db) =>
						db.transaction(async (tx) => {
							await tx
								.update(Db.videos)
								.set({
									duration: updateIfDefined(
										body.durationInSecs,
										Db.videos.duration,
									),
									width: updateIfDefined(body.width, Db.videos.width),
									height: updateIfDefined(body.height, Db.videos.height),
									fps: updateIfDefined(body.fps, Db.videos.fps),
								})
								.where(
									and(
										eq(Db.videos.id, Video.VideoId.make(videoId)),
										eq(Db.videos.ownerId, user.id),
									),
								);
							await tx
								.delete(Db.videoUploads)
								.where(
									eq(Db.videoUploads.videoId, Video.VideoId.make(videoId)),
								);
						}),
					);

					const mediaServerUrl = serverEnv().MEDIA_SERVER_URL;
					let mediaProcessingPending = false;
					const remuxAllowed = Effect.promise(() =>
						getMediaProcessingRejection({
							ownerId: user.id,
							rawFileKey: fileKey,
						}),
					).pipe(Effect.map((rejection) => rejection === null));
					if (
						bucket.provider === "s3" &&
						video.source.type === "webMP4" &&
						mediaServerUrl &&
						(yield* remuxAllowed)
					) {
						const webhookSecret = serverEnv().MEDIA_SERVER_WEBHOOK_SECRET;
						const inputUrl = yield* bucket.getInternalSignedObjectUrl(fileKey, {
							expiresIn: MEDIA_SERVER_PRESIGNED_GET_EXPIRES_SECONDS,
						});
						const outputPresignedUrl = yield* bucket.getInternalPresignedPutUrl(
							fileKey,
							{
								ContentType: "video/mp4",
								CacheControl: "max-age=31536000",
								Metadata: {
									userId: user.id,
									source: "cap-multipart-upload",
								},
							},
							{ expiresIn: MEDIA_SERVER_PRESIGNED_PUT_EXPIRES_SECONDS },
						);
						const previewGifKey = `${user.id}/${videoId}/preview/animated-preview.gif`;
						const previewGifPresignedUrl =
							yield* bucket.getInternalPresignedPutUrl(
								previewGifKey,
								{
									ContentType: "image/gif",
									CacheControl: "public, max-age=31536000, immutable",
								},
								{ expiresIn: MEDIA_SERVER_PRESIGNED_PUT_EXPIRES_SECONDS },
							);

						mediaProcessingPending = yield* Effect.tryPromise({
							try: async () => {
								const remux = await startFaststartRemux({
									mediaServerUrl,
									webhookSecret,
									request: {
										videoId,
										userId: user.id,
										videoUrl: inputUrl,
										outputPresignedUrl,
										previewGifPresignedUrl,
									},
									onRetriesSettled: async (queued) => {
										if (queued) return;
										const result = await queueVideoTranscription(
											Video.VideoId.make(videoId),
										);
										if (!result.success) {
											console.warn(
												"Failed to queue transcription after multipart upload",
												{ videoId, message: result.message },
											);
										}
									},
								});
								return remux !== "failed";
							},
							catch: (cause) =>
								cause instanceof Error ? cause : new Error(String(cause)),
						}).pipe(
							Effect.catchAll((error) => {
								console.error("Failed to queue faststart remux:", error);
								return Effect.succeed(false);
							}),
						);
					}

					if (
						shouldQueueTranscriptionAfterMultipartComplete(
							video.source.type,
							mediaProcessingPending,
						)
					) {
						yield* Effect.tryPromise(() =>
							queueVideoTranscription(Video.VideoId.make(videoId)),
						).pipe(
							Effect.tap((result) =>
								result.success
									? Effect.succeed(undefined)
									: Effect.logWarning(
											"Failed to queue transcription after multipart upload",
											{ videoId, message: result.message },
										),
							),
							Effect.catchAll((error) =>
								Effect.logWarning(
									"Failed to queue transcription after multipart upload",
									{ videoId, error },
								),
							),
						);
					}

					if (subpath === "result.mp4")
						runAfterResponse(() =>
							measureFreePlanObject(Video.VideoId.make(videoId), fileKey, {
								anyAge: true,
								fresh: true,
								identity: objectIdentity,
							}),
						);

					return c.json({
						location: result.Location,
						objectIdentity,
						success: true,
						fileKey,
					});
				}).pipe(
					Effect.catchAllCause((completeError) => {
						console.error(
							"Failed to complete multipart upload:",
							completeError,
						);
						return Effect.succeed(
							c.json(
								{
									error: "Failed to complete multipart upload",
									details:
										completeError instanceof Error
											? completeError.message
											: String(completeError),
									uploadId,
									fileKey,
									parts: formattedParts.length,
								},
								500,
							),
						);
					}),
				);
			}).pipe(
				Effect.catchAll((error) => {
					console.error("Multipart upload failed:", error);

					return Effect.succeed(
						c.json(
							{
								error: "Error completing multipart upload",
								details: error instanceof Error ? error.message : String(error),
							},
							500,
						),
					);
				}),
			);
		}).pipe(
			Effect.provide(makeCurrentUserLayer(user)),
			provideOptionalAuth,
			runPromiseAnyEnv,
		);
	},
);

app.post("/abort", abortRequestValidator, (c) => {
	const { uploadId, ...body } = c.req.valid("json");
	const user = c.get("user");

	const fileKey = getMultipartFileKey(user.id, body);

	const videoIdFromFileKey = fileKey.split("/")[1];
	const videoIdRaw = "videoId" in body ? body.videoId : videoIdFromFileKey;
	if (!videoIdRaw) return c.text("Video id not found", 400);
	const videoId = Video.VideoId.make(videoIdRaw);

	return Effect.gen(function* () {
		const policy = yield* VideosPolicy;
		const db = yield* Database;

		const maybeVideo = yield* policy.getOwnedById(videoId);
		if (Option.isNone(maybeVideo)) {
			c.status(404);
			return c.text(`Video '${encodeURIComponent(videoId)}' not found`);
		}
		const [video] = maybeVideo.value;

		const replacement = yield* Effect.try(() =>
			decodeDesktopReuploadToken(uploadId),
		);
		if (replacement) {
			yield* Effect.try(() =>
				assertDesktopReuploadTarget(replacement, video, fileKey),
			);
			if (video.source.outputKey === replacement.outputKey) {
				return c.json({
					success: true,
					fileKey: replacement.outputKey,
					uploadId,
				});
			}
			const [bucket] = yield* Storage.getAccessForVideo(video, {
				resolvePublishedOutput: false,
			});
			yield* Effect.try(() =>
				assertDesktopReuploadTarget(
					replacement,
					video,
					fileKey,
					bucket.provider,
				),
			);

			yield* db.use((db) =>
				db
					.delete(Db.videoUploads)
					.where(
						and(
							eq(Db.videoUploads.videoId, videoId),
							eq(Db.videoUploads.rawFileKey, replacement.outputKey),
						),
					),
			);
			// Drive abort deletes the object mapping, which may already be used by a concurrent publication.
			if (bucket.provider === "s3") {
				yield* bucket.multipart
					.abort(replacement.outputKey, replacement.uploadId)
					.pipe(
						Effect.catchAll(() =>
							Effect.logWarning(
								"Could not abort canceled replacement storage upload",
							),
						),
					);
			}

			return c.json({
				success: true,
				fileKey: replacement.outputKey,
				uploadId,
			});
		}

		if (isStudioSourceUpload(getSubpath(body) ?? "")) {
			const [bucket] = yield* Storage.getAccessForVideo(video, {
				resolvePublishedOutput: false,
			});
			if (bucket.provider === "s3") {
				yield* bucket.multipart
					.abort(fileKey, uploadId)
					.pipe(
						Effect.catchAll(() =>
							Effect.logWarning("Studio source upload was already completed"),
						),
					);
			}
			return c.json({ success: true, fileKey, uploadId });
		}

		const [bucket] = yield* Storage.getAccessForVideo(video);

		console.log(`Aborting multipart upload ${uploadId} for key: ${fileKey}`);
		yield* bucket.multipart.abort(fileKey, uploadId);

		yield* db.use((db) =>
			db.delete(Db.videoUploads).where(eq(Db.videoUploads.videoId, videoId)),
		);

		return c.json({ success: true, fileKey, uploadId });
	}).pipe(
		Effect.catchAll((error) => {
			console.error("Failed to abort multipart upload:", error);

			return Effect.succeed(
				c.json(
					{
						error: "Failed to abort multipart upload",
						details: error instanceof Error ? error.message : String(error),
					},
					500,
				),
			);
		}),
		Effect.provide(makeCurrentUserLayer(user)),
		provideOptionalAuth,
		runPromiseAnyEnv,
	);
});
