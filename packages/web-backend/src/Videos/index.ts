import { nanoId } from "@cap/database/helpers";
import {
	findAccessibleOrganization,
	resolveOrCreateActiveOrganization,
} from "@cap/database/organization-pointer";
import * as Db from "@cap/database/schema";
import { getNewVideoPublic } from "@cap/database/video-sharing-default";
import { buildEnv, NODE_ENV, serverEnv } from "@cap/env";
import { dub, userIsPro } from "@cap/utils";
import {
	CurrentUser,
	DatabaseError,
	type Folder,
	type Organisation,
	Policy,
	Storage as StorageDomain,
	Video,
} from "@cap/web-domain";
import * as Dz from "drizzle-orm";
import { Array as Arr, Cause, Effect, Exit, Option } from "effect";
import type { Schema } from "effect/Schema";

import { Database } from "../Database.ts";
import { getCustomThumbnailKey } from "../Storage/custom-thumbnail.ts";
import { Storage as StorageService } from "../Storage/index.ts";
import { getPublishedRecordingThumbnailKey } from "../Storage/recording-output.ts";
import { Tinybird } from "../Tinybird/index.ts";
import { getDuplicateVideoMetadata, planVideoDuplicate } from "./duplicate.ts";
import { VideosPolicy } from "./VideosPolicy.ts";
import type { CreateVideoInput as RepoCreateVideoInput } from "./VideosRepo.ts";
import { VideosRepo } from "./VideosRepo.ts";

const DEFAULT_ANALYTICS_RANGE_DAYS = 90;
const escapeSqlLiteral = (value: string) =>
	value.replace(/\\/g, "\\\\").replace(/'/g, "''");
const formatDate = (date: Date) => date.toISOString().slice(0, 10);
const formatDateTime = (date: Date) =>
	date.toISOString().slice(0, 19).replace("T", " ");
const buildPathname = (videoId: Video.VideoId) => `/s/${videoId}`;
const SCREENSHOT_OBJECT_KEY_SUFFIXES = [
	"screenshot/screen-capture.png",
	"screenshot/screen-capture.jpg",
	"screenshot/screen-capture.jpeg",
	"screen-capture.jpg",
	"screen-capture.jpeg",
];
const SCREENSHOT_OBJECT_LIST_PREFIXES = [
	"screenshot/screen-capture.",
	"screen-capture.",
];
const SCREENSHOT_OBJECT_LIST_MAX_KEYS = 100;
type StorageBucket = Effect.Effect.Success<
	ReturnType<StorageService["getAccessForVideo"]>
>[0];
type ScreenshotObject = {
	Key?: string | null;
	LastModified?: Date | string | number | null;
};
type ScreenshotCandidate = {
	key: string;
	suffixIndex: number;
	lastModified: number | null;
};
const getScreenshotObjectTime = (value: ScreenshotObject["LastModified"]) => {
	if (value == null) return null;
	const time =
		value instanceof Date ? value.getTime() : new Date(value).getTime();
	return Number.isFinite(time) ? time : null;
};
export const findScreenshotObjectKey = (
	contents: ReadonlyArray<ScreenshotObject>,
) => {
	const candidates = contents
		.map((item): ScreenshotCandidate | null => {
			const key = item.Key;
			if (!key) return null;
			const suffixIndex = SCREENSHOT_OBJECT_KEY_SUFFIXES.findIndex((suffix) =>
				key.endsWith(suffix),
			);
			if (suffixIndex < 0) return null;
			return {
				key,
				suffixIndex,
				lastModified: getScreenshotObjectTime(item.LastModified),
			};
		})
		.filter((item): item is ScreenshotCandidate => item !== null)
		.sort((a, b) => {
			if (a.lastModified !== null || b.lastModified !== null) {
				const timeDiff =
					(b.lastModified ?? Number.NEGATIVE_INFINITY) -
					(a.lastModified ?? Number.NEGATIVE_INFINITY);
				if (timeDiff !== 0) return timeDiff;
			}
			return a.suffixIndex - b.suffixIndex;
		});

	return candidates[0]?.key ?? null;
};

export const findStoredScreenshotKey = Effect.fn(
	"Videos.findStoredScreenshotKey",
)(function* (bucket: StorageBucket, videoPrefix: string) {
	for (const prefix of SCREENSHOT_OBJECT_LIST_PREFIXES) {
		const page = yield* bucket.listObjects({
			prefix: `${videoPrefix}${prefix}`,
			maxKeys: SCREENSHOT_OBJECT_LIST_MAX_KEYS,
		});
		const key = findScreenshotObjectKey(page.Contents ?? []);
		if (key) return key;
	}
	return null;
});

const getFileExtensionFromKey = (fileKey: string) => {
	const fileName = fileKey.split("/").at(-1) ?? "";
	const extension = fileName.split(".").at(-1)?.toLowerCase();

	if (!extension || extension === fileName.toLowerCase()) {
		return null;
	}

	return extension;
};

type UploadProgressUpdateInput = Schema.Type<
	typeof Video.UploadProgressUpdateInput
>;
type InstantRecordingCreateInput = Schema.Type<
	typeof Video.InstantRecordingCreateInput
>;
type OptionValue<T> = T extends Option.Option<infer Value> ? Value : never;
type RepoMetadataValue = OptionValue<RepoCreateVideoInput["metadata"]>;

const INSTANT_UPLOAD_OPEN_MS = (1800 + 60) * 1000;
type RepoTranscriptionStatusValue = OptionValue<
	RepoCreateVideoInput["transcriptionStatus"]
>;

const nextObjectPage = (
	page: { IsTruncated?: boolean; NextContinuationToken?: string },
	seen: Set<string>,
) => {
	const next = page.NextContinuationToken;
	if ((page.IsTruncated && !next) || (next && seen.has(next))) {
		return Effect.fail(
			new StorageDomain.StorageError({
				cause: new Error("Storage returned an invalid continuation token"),
			}),
		);
	}
	if (next) seen.add(next);
	return Effect.succeed(next);
};

const purgeStoragePrefix = Effect.fn("Videos.purgeStoragePrefix")(function* (
	bucket: StorageBucket,
	prefix: string,
) {
	let continuationToken: string | undefined;
	const seenTokens = new Set<string>();
	do {
		const listedObjects = yield* bucket.listObjects({
			prefix,
			continuationToken,
		});
		continuationToken = yield* nextObjectPage(listedObjects, seenTokens);
		if (listedObjects.Contents?.length) {
			if (
				listedObjects.Contents.some(
					(content) => !content.Key?.startsWith(prefix),
				)
			) {
				return yield* Effect.fail(
					new StorageDomain.StorageError({
						cause: new Error("Storage returned an unexpected recording key"),
					}),
				);
			}
			yield* bucket.deleteObjects(
				listedObjects.Contents.map((content) => ({ Key: content.Key })),
			);
		}
	} while (continuationToken);
});

const DEFAULT_SIGNED_URL_EXPIRES_SECONDS = 60 * 60;

// Keep RPC and /api/v1 signed download/thumbnail URLs bounded by `linkExpiresAt`
// for non-owners so previously minted URLs cannot outlive link revocation or deletion.
const resolveLinkExpirySigningOptions = (
	video: Video.Video,
	viewerIsOwner: boolean,
	viewerHasMemberAccess: boolean,
): { expiresIn: number } | undefined | null => {
	if (viewerIsOwner) return undefined;
	const expiresAt = Option.getOrNull(video.linkExpiresAt);
	if (!expiresAt) return undefined;
	const action = Option.getOrNull(video.linkExpiryAction);
	if (action !== "delete" && viewerHasMemberAccess) return undefined;
	const remainingSeconds = Math.floor(
		(expiresAt.getTime() - Date.now()) / 1000,
	);
	if (remainingSeconds <= 0) return null;
	return {
		expiresIn: Math.max(
			1,
			Math.min(DEFAULT_SIGNED_URL_EXPIRES_SECONDS, remainingSeconds),
		),
	};
};

export class Videos extends Effect.Service<Videos>()("Videos", {
	effect: Effect.gen(function* () {
		const db = yield* Database;

		const ownerOrOrganizationHasPro = (videoId: Video.VideoId) =>
			Effect.gen(function* () {
				const planFields = {
					stripeSubscriptionStatus: Db.users.stripeSubscriptionStatus,
					thirdPartyStripeSubscriptionId:
						Db.users.thirdPartyStripeSubscriptionId,
				};
				const [owner] = yield* db.use((db) =>
					db
						.select(planFields)
						.from(Db.videos)
						.innerJoin(Db.users, Dz.eq(Db.users.id, Db.videos.ownerId))
						.where(Dz.eq(Db.videos.id, videoId))
						.limit(1),
				);
				if (userIsPro(owner)) return true;
				const [organizationOwner] = yield* db.use((db) =>
					db
						.select(planFields)
						.from(Db.videos)
						.innerJoin(
							Db.organizations,
							Dz.eq(Db.organizations.id, Db.videos.orgId),
						)
						.innerJoin(Db.users, Dz.eq(Db.users.id, Db.organizations.ownerId))
						.where(Dz.eq(Db.videos.id, videoId))
						.limit(1),
				);
				return userIsPro(organizationOwner);
			}).pipe(Effect.orElseSucceed(() => false));
		const repo = yield* VideosRepo;
		const policy = yield* VideosPolicy;
		const storage = yield* StorageService;
		const tinybird = yield* Tinybird;

		const getByIdForViewing = (id: Video.VideoId) =>
			policy.getViewableById(id).pipe(Effect.withSpan("Videos.getById"));

		const getAnalyticsCounts = Effect.fn("Videos.getAnalyticsCounts")(
			function* (
				analyticsVideos: ReadonlyArray<{
					id: Video.VideoId;
					orgId: string;
				}>,
			) {
				const now = new Date();
				const from = new Date(
					now.getTime() - DEFAULT_ANALYTICS_RANGE_DAYS * 24 * 60 * 60 * 1000,
				);
				const countsByPathname = new Map<string, number>();

				const videosByOrg = new Map<
					string,
					Array<{ videoId: Video.VideoId; pathname: string }>
				>();
				for (const video of analyticsVideos) {
					const key = video.orgId;
					if (!videosByOrg.has(key)) {
						videosByOrg.set(key, []);
					}
					const entries = videosByOrg.get(key);
					if (entries) {
						entries.push({
							videoId: video.id,
							pathname: buildPathname(video.id),
						});
					}
				}

				const runTinybirdQuery = <
					Row extends { pathname?: string | null; views?: number },
				>(
					sql: string,
				) =>
					tinybird.querySql<Row>(sql).pipe(
						Effect.catchAll((error) => {
							console.error("tinybird analytics query failed", {
								sql,
								error,
							});
							return Effect.succeed<{ data: Row[] }>({ data: [] });
						}),
						Effect.map((response) => response.data ?? []),
					);

				for (const [orgKey, entries] of videosByOrg) {
					const pathnames = entries.map((entry) => entry.pathname);
					if (pathnames.length === 0) continue;

					const escapedPathnames = pathnames
						.map((pathname) => `'${escapeSqlLiteral(pathname)}'`)
						.join(", ");
					const tenantCondition =
						orgKey.length > 0
							? `tenant_id = '${escapeSqlLiteral(orgKey)}' AND `
							: "";

					const aggregateSql = `
						SELECT pathname, coalesce(uniqMerge(visits), 0) AS views
						FROM analytics_pages_mv
						WHERE ${tenantCondition}pathname IN (${escapedPathnames})
							AND date BETWEEN toDate('${formatDate(from)}') AND toDate('${formatDate(now)}')
						GROUP BY pathname
					`;

					const rawSql = `
						SELECT coalesce(pathname, '') AS pathname, coalesce(uniq(session_id), 0) AS views
						FROM analytics_events
						WHERE ${tenantCondition}pathname IN (${escapedPathnames})
							AND action = 'page_hit'
							AND timestamp BETWEEN toDateTime('${formatDateTime(from)}') AND toDateTime('${formatDateTime(now)}')
						GROUP BY pathname
					`;

					const aggregateRows = yield* runTinybirdQuery(aggregateSql);
					const rows =
						aggregateRows.length > 0
							? aggregateRows
							: yield* runTinybirdQuery(rawSql);

					for (const row of rows) {
						const pathname = row.pathname ?? "";
						const value = Number(row.views ?? 0);
						if (!pathname) continue;
						countsByPathname.set(pathname, Number.isFinite(value) ? value : 0);
					}
				}

				for (const video of analyticsVideos) {
					const pathname = buildPathname(video.id);
					if (!countsByPathname.has(pathname)) {
						countsByPathname.set(pathname, 0);
					}
				}

				return countsByPathname;
			},
		);

		const resolveSigningOptionsForCurrentViewer = (video: Video.Video) =>
			Effect.gen(function* () {
				const viewer = yield* Effect.serviceOption(CurrentUser);
				const viewerIsOwner = Option.exists(
					viewer,
					(user) => user.id === video.ownerId,
				);
				if (
					viewerIsOwner ||
					!Option.isOption(video.linkExpiresAt) ||
					Option.isNone(video.linkExpiresAt)
				) {
					return undefined;
				}
				const action = Option.isOption(video.linkExpiryAction)
					? Option.getOrNull(video.linkExpiryAction)
					: null;
				const viewerHasMemberAccess =
					action !== "delete" && Option.isSome(viewer)
						? yield* policy.hasExplicitMemberAccess(video)
						: false;
				return resolveLinkExpirySigningOptions(
					video,
					viewerIsOwner,
					viewerHasMemberAccess,
				);
			});

		const getThumbnailURLForVideo = Effect.fn("Videos.getThumbnailURLForVideo")(
			function* (video: Video.Video) {
				const signingOptions =
					yield* resolveSigningOptionsForCurrentViewer(video);
				if (signingOptions === null) return Option.none<string>();

				const [bucket] = yield* storage.getAccessForVideo(video);
				const customThumbnail = getCustomThumbnailKey({
					id: video.id,
					ownerId: video.ownerId,
					metadata: Option.getOrNull(video.metadata),
				});
				if (customThumbnail) {
					return Option.some(
						yield* signingOptions
							? bucket.getSignedObjectUrl(customThumbnail, signingOptions)
							: bucket.getSignedObjectUrl(customThumbnail),
					);
				}
				const publishedThumbnail = getPublishedRecordingThumbnailKey(video);
				if (publishedThumbnail) {
					return Option.some(
						yield* signingOptions
							? bucket.getSignedObjectUrl(publishedThumbnail, signingOptions)
							: bucket.getSignedObjectUrl(publishedThumbnail),
					);
				}
				const thumbnailKey = yield* findStoredScreenshotKey(
					bucket,
					`${video.ownerId}/${video.id}/`,
				);
				if (!thumbnailKey) return Option.none<string>();
				const url = yield* signingOptions
					? bucket.getSignedObjectUrl(thumbnailKey, signingOptions)
					: bucket.getSignedObjectUrl(thumbnailKey);
				return Option.some(url);
			},
		);

		const getAnalyticsBulkInternal = Effect.fn("Videos.getAnalyticsBulk")(
			function* (videoIds: ReadonlyArray<Video.VideoId>) {
				if (videoIds.length === 0)
					return [] as Array<Exit.Exit<{ count: number }, unknown>>;

				const rows = yield* db.use((database) =>
					database
						.select({
							id: Db.videos.id,
							orgId: Db.videos.orgId,
							ownerId: Db.videos.ownerId,
							public: Db.videos.public,
							password: Db.videos.password,
							linkExpiresAt: Db.videos.linkExpiresAt,
							linkExpiryAction: Db.videos.linkExpiryAction,
							linkExpiredAt: Db.videos.linkExpiredAt,
						})
						.from(Db.videos)
						.where(Dz.inArray(Db.videos.id, [...new Set(videoIds)])),
				);
				const policyExits = yield* policy.canViewLoadedBulk(
					rows.map(
						(video) => [video, Option.fromNullable(video.password)] as const,
					),
				);
				const resultsById = new Map(
					Arr.zipWith(
						rows,
						policyExits,
						(video, exit) =>
							[video.id, Exit.map(exit, () => Option.some(video))] as const,
					),
				);
				const videoExits = videoIds.map(
					(videoId) =>
						resultsById.get(videoId) ??
						Exit.succeed(Option.none<(typeof rows)[number]>()),
				);
				const analyticsVideos = videoExits.flatMap((exit) => {
					if (!Exit.isSuccess(exit) || Option.isNone(exit.value)) return [];
					const video = exit.value.value;
					return [{ id: video.id, orgId: video.orgId }];
				});
				const countsByPathname = yield* getAnalyticsCounts(analyticsVideos);

				return videoExits.map((exit, index) =>
					Exit.map(exit, () => ({
						count:
							countsByPathname.get(buildPathname(videoIds[index] ?? "")) ?? 0,
					})),
				);
			},
		);

		const getAnalyticsBulkForOwner = Effect.fn(
			"Videos.getAnalyticsBulkForOwner",
		)(function* (
			videoIds: ReadonlyArray<Video.VideoId>,
			ownerId: (typeof Db.videos.$inferSelect)["ownerId"],
		) {
			if (videoIds.length === 0) return [];
			const uniqueVideoIds = Array.from(new Set(videoIds));
			const rows = yield* db.use((database) =>
				database
					.select({ id: Db.videos.id, orgId: Db.videos.orgId })
					.from(Db.videos)
					.where(
						Dz.and(
							Dz.eq(Db.videos.ownerId, ownerId),
							Dz.inArray(Db.videos.id, uniqueVideoIds),
						),
					),
			);
			const countsByPathname = yield* getAnalyticsCounts(rows);

			return videoIds.map((videoId) => ({
				count: countsByPathname.get(buildPathname(videoId)) ?? 0,
			}));
		});

		return {
			/*
			 * Get a video by ID. Will fail if the user does not have access.
			 */
			// This is only for external use since it does an access check,
			// internal use should prefer the repo directly
			getByIdForViewing,

			/*
			 * Delete a video. Will fail if the user does not have access.
			 */
			delete: Effect.fn("Videos.delete")(function* (videoId: Video.VideoId) {
				const maybeVideo = yield* policy.getOwnedById(videoId);
				if (Option.isNone(maybeVideo))
					return yield* Effect.fail(new Video.NotFoundError());
				const [video] = maybeVideo.value;

				const [bucket] = yield* storage.getAccessForVideo(video);

				yield* repo.prepareDelete(video.id, video.ownerId);
				yield* purgeStoragePrefix(bucket, `${video.ownerId}/${video.id}/`);
				yield* repo.delete(video.id, video.ownerId);
				yield* Effect.log(`Deleted video ${video.id}`);
			}),

			deleteExpiredById: Effect.fn("Videos.deleteExpiredById")(function* (
				videoId: Video.VideoId,
				now: Date,
			) {
				const maybeVideo = yield* repo.getById(videoId);
				if (Option.isNone(maybeVideo)) return false;
				const [video] = maybeVideo.value;

				const claimed = yield* repo.prepareDeleteExpired(
					video.id,
					video.ownerId,
					now,
				);
				if (!claimed) return false;

				const retryAt = new Date(now.getTime() + 15 * 60 * 1000);
				yield* Effect.gen(function* () {
					const [bucket] = yield* storage.getAccessForVideo(video);
					yield* purgeStoragePrefix(bucket, `${video.ownerId}/${video.id}/`);
					yield* repo.delete(video.id, video.ownerId);
				}).pipe(
					Effect.tapError(() =>
						repo
							.deferDeleteExpiredRetry(video.id, now, retryAt)
							.pipe(Effect.ignore),
					),
				);
				yield* Effect.log(`Expired and deleted video ${video.id}`);
				return true;
			}),

			/*
			 * Duplicates a video, its metadata, and its media files.
			 * Comments and reactions will not be duplicated or carried over.
			 */
			duplicate: Effect.fn("Videos.duplicate")(function* (
				videoId: Video.VideoId,
			) {
				const maybeVideo = yield* policy.getOwnedById(videoId);
				if (Option.isNone(maybeVideo))
					return yield* Effect.fail(new Video.NotFoundError());
				const [video, password] = maybeVideo.value;

				const [row] = yield* db.use((db) =>
					db
						.select({
							isScreenshot: Db.videos.isScreenshot,
							settings: Db.videos.settings,
						})
						.from(Db.videos)
						.where(Dz.eq(Db.videos.id, videoId)),
				);
				if (!row) return yield* Effect.fail(new Video.NotFoundError());

				const [bucket] = yield* storage.getAccessForVideo(video);

				const plan = planVideoDuplicate(video);
				const newVideoId = Video.VideoId.make(nanoId());
				if (Option.isSome(yield* repo.getById(newVideoId))) {
					return yield* Effect.fail(
						new StorageDomain.StorageError({
							cause: new Error("Duplicate video id is already in use"),
						}),
					);
				}

				const prefix = `${video.ownerId}/${video.id}/`;
				const newPrefix = `${video.ownerId}/${newVideoId}/`;
				const attemptedKeys: string[] = [];
				let publicationAttempted = false;

				const copyObject = (key: string) =>
					Effect.gen(function* () {
						const newKey = `${newPrefix}${key.slice(prefix.length)}`;
						attemptedKeys.push(newKey);
						yield* bucket.copyObjectForRecording(
							`${bucket.bucketName}/${key}`,
							newKey,
						);
					});
				yield* Effect.gen(function* () {
					for (const key of plan.publishedKeys) yield* copyObject(key);
					let continuationToken: string | undefined;
					const seenTokens = new Set<string>();
					do {
						const allObjects = yield* bucket.listObjects({
							prefix,
							continuationToken,
						});
						continuationToken = yield* nextObjectPage(allObjects, seenTokens);
						for (const object of allObjects.Contents ?? []) {
							const key = object.Key;
							if (!key?.startsWith(prefix)) {
								return yield* Effect.fail(
									new StorageDomain.StorageError({
										cause: new Error(
											"Storage returned an unexpected recording key",
										),
									}),
								);
							}
							if (plan.copiesListedKey(key)) yield* copyObject(key);
						}
					} while (continuationToken);
					publicationAttempted = true;
					const hasPassword = Option.isSome(password);
					yield* repo.create(
						{
							ownerId: video.ownerId,
							orgId: video.orgId,
							name: video.name,
							public: video.public,
							source: plan.source,
							metadata: Option.map(video.metadata, getDuplicateVideoMetadata),
							bucketId: video.bucketId,
							storageIntegrationId: video.storageIntegrationId,
							folderId: video.folderId,
							transcriptionStatus: video.transcriptionStatus,
							width: video.width,
							height: video.height,
							duration: video.duration,
							isScreenshot: row.isScreenshot,
							settings: row.settings,
							...(hasPassword ? { password: password.value } : {}),
						},
						{ id: newVideoId },
					);
				}).pipe(
					Effect.onError(() =>
						Effect.gen(function* () {
							if (
								publicationAttempted &&
								Option.isSome(yield* repo.getById(newVideoId))
							) {
								return;
							}
							for (
								let offset = 0;
								offset < attemptedKeys.length;
								offset += 1000
							) {
								yield* bucket.deleteObjects(
									attemptedKeys
										.slice(offset, offset + 1000)
										.map((Key) => ({ Key })),
								);
							}
						}).pipe(
							Effect.catchAllCause(() =>
								Effect.logWarning(
									"Recording duplicate cleanup did not finish",
									{
										videoId: newVideoId,
									},
								),
							),
						),
					),
				);

				return newVideoId;
			}),

			/*
			 * Gets the progress of a video upload.
			 */
			getUploadProgress: Effect.fn("Videos.getUploadProgress")(function* (
				videoId: Video.VideoId,
			) {
				const [result] = yield* db
					.use((db) =>
						db
							.select({
								uploaded: Db.videoUploads.uploaded,
								total: Db.videoUploads.total,
								startedAt: Db.videoUploads.startedAt,
								updatedAt: Db.videoUploads.updatedAt,
								phase: Db.videoUploads.phase,
								processingProgress: Db.videoUploads.processingProgress,
								processingMessage: Db.videoUploads.processingMessage,
								processingError: Db.videoUploads.processingError,
								rawFileKey: Db.videoUploads.rawFileKey,
								processingJobState: Db.videoProcessingJobs.state,
							})
							.from(Db.videoUploads)
							.leftJoin(
								Db.videoProcessingJobs,
								Dz.eq(Db.videoProcessingJobs.videoId, Db.videoUploads.videoId),
							)
							.where(Dz.eq(Db.videoUploads.videoId, videoId)),
					)
					.pipe(Policy.withPublicPolicy(policy.canView(videoId)));

				if (result == null) return Option.none();
				const automaticRetry =
					result.processingJobState === "committing" ||
					result.processingJobState === "queued" ||
					result.processingJobState === "processing" ||
					result.processingJobState === "retry";
				const errorKind = automaticRetry
					? undefined
					: Video.getUploadProgressErrorKind(result.processingError);
				const processingErrorKind =
					errorKind === "upgrade-required" &&
					(yield* ownerOrOrganizationHasPro(videoId))
						? undefined
						: errorKind;
				return Option.some(
					new Video.UploadProgress({
						uploaded: result.uploaded,
						total: result.total,
						startedAt: result.startedAt,
						updatedAt: result.updatedAt,
						phase: automaticRetry ? "processing" : result.phase,
						processingProgress: result.processingProgress,
						processingMessage: Option.fromNullable(result.processingMessage),
						processingError: Option.none(),
						processingErrorKind,
						hasRawFallback: result.rawFileKey != null,
						automaticRetry,
					}),
				);
			}),

			updateUploadProgress: Effect.fn("Videos.updateUploadProgress")(function* (
				input: UploadProgressUpdateInput,
			) {
				const uploaded = Math.min(input.uploaded, input.total);
				const total = input.total;
				const updatedAt = input.updatedAt;
				const videoId = input.videoId;

				const [record] = yield* db.use((db) =>
					db
						.select({
							video: Db.videos,
							upload: Db.videoUploads,
						})
						.from(Db.videos)
						.leftJoin(
							Db.videoUploads,
							Dz.eq(Db.videos.id, Db.videoUploads.videoId),
						)
						.where(Dz.eq(Db.videos.id, videoId)),
				);

				if (!record) return yield* Effect.fail(new Video.NotFoundError());
				yield* policy.isOwnerLoaded(record.video);

				yield* db.use((db) =>
					db.transaction(async (tx) => {
						if (record.upload) {
							await tx
								.update(Db.videoUploads)
								.set({
									uploaded,
									total,
									updatedAt,
								})
								.where(
									Dz.and(
										Dz.eq(Db.videoUploads.videoId, videoId),
										Dz.lte(Db.videoUploads.updatedAt, updatedAt),
									),
								);
							return;
						}

						await tx.insert(Db.videoUploads).values({
							videoId,
							uploaded,
							total,
							updatedAt,
						});
					}),
				);

				return true as const;
			}),

			createInstantRecording: Effect.fn("Videos.createInstantRecording")(
				function* (input: InstantRecordingCreateInput) {
					const user = yield* CurrentUser;

					// Clients keep sending an organization they were removed from
					// (the extension caches it), so that records into the user's
					// usable active organization instead, creating a personal one
					// when none is left. A usable pointer must still match a
					// requested organization the user can use.
					const requested = yield* db.use((db) =>
						findAccessibleOrganization(db, user.id, input.orgId),
					);
					const active = yield* db.use((db) =>
						findAccessibleOrganization(db, user.id, user.activeOrganizationId),
					);
					let orgId: Organisation.OrganisationId;
					if (active) {
						if (requested && active.id !== requested.id)
							return yield* Effect.fail(new Policy.PolicyDeniedError());
						orgId = active.id;
					} else if (requested) {
						orgId = requested.id;
						yield* db.use((db) =>
							db
								.update(Db.users)
								.set({ activeOrganizationId: requested.id })
								.where(
									Dz.and(
										Dz.eq(Db.users.id, user.id),
										Dz.eq(
											Db.users.activeOrganizationId,
											user.activeOrganizationId,
										),
									),
								),
						);
					} else {
						const resolved = yield* db.use((db) =>
							resolveOrCreateActiveOrganization(db, user),
						);
						if (!resolved)
							return yield* Effect.fail(new Policy.PolicyDeniedError());
						orgId = resolved.id;
					}

					const folderId: RepoCreateVideoInput["folderId"] =
						input.folderId ?? Option.none<Folder.FolderId>();
					if (Option.isSome(folderId)) {
						const requestedFolderId = folderId.value;
						const [folder] = yield* db.use((db) =>
							db
								.select({ id: Db.folders.id })
								.from(Db.folders)
								.where(
									Dz.and(
										Dz.eq(Db.folders.id, requestedFolderId),
										Dz.eq(Db.folders.organizationId, orgId),
										Dz.eq(Db.folders.createdById, user.id),
										Dz.isNull(Db.folders.spaceId),
									),
								)
								.limit(1),
						);
						if (!folder)
							return yield* Effect.fail(new Policy.PolicyDeniedError());
					}

					const writable = yield* storage.getWritableAccessForUser(
						user.id,
						orgId,
					);
					const bucketId: RepoCreateVideoInput["bucketId"] = writable.bucketId;
					const storageIntegrationId: RepoCreateVideoInput["storageIntegrationId"] =
						writable.storageIntegrationId;
					const width: RepoCreateVideoInput["width"] = Option.fromNullable(
						input.width,
					);
					const height: RepoCreateVideoInput["height"] = Option.fromNullable(
						input.height,
					);
					const duration: RepoCreateVideoInput["duration"] =
						Option.fromNullable(input.durationSeconds);

					const now = new Date();
					const formattedDate = `${now.getDate()} ${now.toLocaleString(
						"default",
						{
							month: "long",
						},
					)} ${now.getFullYear()}`;

					const createData: RepoCreateVideoInput = {
						ownerId: user.id,
						orgId,
						name: `Cap Recording - ${formattedDate}`,
						public: yield* Effect.tryPromise({
							try: () => getNewVideoPublic(orgId),
							catch: (cause) => new DatabaseError({ cause }),
						}),
						source: { type: "webMP4" },
						bucketId,
						storageIntegrationId,
						folderId,
						width,
						height,
						duration,
						metadata: Option.some<RepoMetadataValue>({
							freePlanUploadOpenUntil: new Date(
								now.getTime() + INSTANT_UPLOAD_OPEN_MS,
							).toISOString(),
						}),
						transcriptionStatus: Option.none<RepoTranscriptionStatusValue>(),
					};
					const videoId = yield* repo.create(createData, {
						initialUpload:
							(input.supportsUploadProgress ?? true)
								? { mode: "singlepart" }
								: undefined,
					});
					const fileKey = `${user.id}/${videoId}/result.mp4`;
					const upload = yield* writable.access.createUploadTarget(fileKey, {
						contentType: "video/mp4",
						fields: {
							"Content-Type": "video/mp4",
							"x-amz-meta-userid": user.id,
							"x-amz-meta-duration": input.durationSeconds
								? input.durationSeconds.toString()
								: "",
							"x-amz-meta-resolution": input.resolution ?? "",
							"x-amz-meta-videocodec": input.videoCodec ?? "",
							"x-amz-meta-audiocodec": input.audioCodec ?? "",
						},
					});
					const canonicalShareUrl = `${serverEnv().WEB_URL}/s/${videoId}`;

					const verifiedCustomDomain = yield* db
						.use((db) =>
							db
								.select({
									customDomain: Db.organizations.customDomain,
									domainVerified: Db.organizations.domainVerified,
								})
								.from(Db.organizations)
								.where(Dz.eq(Db.organizations.id, orgId))
								.limit(1),
						)
						.pipe(
							Effect.map(([org]) =>
								org?.customDomain && org.domainVerified
									? org.customDomain.startsWith("http://") ||
										org.customDomain.startsWith("https://")
										? org.customDomain
										: `https://${org.customDomain}`
									: null,
							),
							Effect.catchAll(() => Effect.succeed(null)),
						);

					const shareUrl = verifiedCustomDomain
						? `${verifiedCustomDomain}/s/${videoId}`
						: canonicalShareUrl;

					if (buildEnv.NEXT_PUBLIC_IS_CAP && NODE_ENV === "production")
						yield* Effect.tryPromise(() =>
							dub().links.create({
								url: canonicalShareUrl,
								domain: "cap.link",
								key: videoId,
							}),
						).pipe(
							Effect.catchAll((error) =>
								Effect.logWarning(`Dub link create failed: ${String(error)}`),
							),
						);

					return {
						id: videoId,
						shareUrl,
						upload,
					};
				},
			),

			create: Effect.fn("Videos.create")(repo.create),

			getDownloadInfo: Effect.fn("Videos.getDownloadInfo")(function* (
				videoId: Video.VideoId,
				options?: { publishedOnly?: boolean },
			) {
				const maybeVideo = yield* policy.getViewableById(videoId);
				if (Option.isNone(maybeVideo))
					return yield* Effect.fail(new Video.NotFoundError());
				const [video] = maybeVideo.value;
				const signingOptions =
					yield* resolveSigningOptionsForCurrentViewer(video);
				if (signingOptions === null) {
					return yield* Effect.fail(new Video.NotFoundError());
				}

				const [bucket] = yield* storage.getAccessForVideo(video);
				const signDownload = (key: string, fileName: string) =>
					signingOptions
						? bucket.getSignedDownloadUrl(key, fileName, signingOptions)
						: bucket.getSignedDownloadUrl(key, fileName);
				const [videoRow] = yield* db.use((db) =>
					db
						.select({ isScreenshot: Db.videos.isScreenshot })
						.from(Db.videos)
						.where(Dz.eq(Db.videos.id, videoId)),
				);

				// Viewers who are not members only ever get the finished MP4: never a
				// screenshot object, and nothing while an upload or processing is still
				// running, when result.mp4 can hold the raw recording.
				if (options?.publishedOnly) {
					if (videoRow?.isScreenshot) return Option.none();
					const [activeUpload] = yield* db.use((db) =>
						db
							.select({ phase: Db.videoUploads.phase })
							.from(Db.videoUploads)
							.where(Dz.eq(Db.videoUploads.videoId, videoId)),
					);
					if (activeUpload && activeUpload.phase !== "complete") {
						return Option.none();
					}
					const published = Video.Video.getSource(video);
					if (!(published instanceof Video.Mp4Source)) return Option.none();
					const exists = yield* bucket.headObject(published.getFileKey()).pipe(
						Effect.map((head) => (head.ContentLength ?? 0) > 0),
						Effect.catchAll(() => Effect.succeed(false)),
					);
					if (!exists) return Option.none();
					const fileName = `${video.name}.mp4`;
					const downloadUrl = yield* signDownload(
						published.getFileKey(),
						fileName,
					);
					return Option.some({ fileName, downloadUrl });
				}

				if (videoRow?.isScreenshot) {
					const listResponse = yield* bucket.listObjects({
						prefix: `${video.ownerId}/${video.id}/`,
					});
					const screenshotKey = findScreenshotObjectKey(
						listResponse.Contents || [],
					);
					if (!screenshotKey) return Option.none();
					const extension = getFileExtensionFromKey(screenshotKey) ?? "jpg";
					const fileName = `${video.name}.${extension}`;
					const downloadUrl = yield* signDownload(screenshotKey, fileName);
					return Option.some({ fileName, downloadUrl });
				}

				const src = Video.Video.getSource(video);

				if (src instanceof Video.Mp4Source && video.source.type === "webMP4") {
					const mp4Head = yield* bucket
						.headObject(src.getFileKey())
						.pipe(Effect.option);

					if (
						Option.isSome(mp4Head) &&
						(mp4Head.value.ContentLength ?? 0) > 0
					) {
						const fileName = `${video.name}.mp4`;
						const downloadUrl = yield* signDownload(src.getFileKey(), fileName);

						return Option.some({ fileName, downloadUrl });
					}

					const [upload] = yield* db.use((db) =>
						db
							.select({ rawFileKey: Db.videoUploads.rawFileKey })
							.from(Db.videoUploads)
							.where(Dz.eq(Db.videoUploads.videoId, video.id)),
					);

					if (upload?.rawFileKey) {
						const extension =
							getFileExtensionFromKey(upload.rawFileKey) ?? "mp4";
						const fileName = `${video.name}.${extension}`;
						const downloadUrl = yield* signDownload(
							upload.rawFileKey,
							fileName,
						);

						return Option.some({ fileName, downloadUrl });
					}
				}

				if (!src) return Option.none();
				if (!(src instanceof Video.Mp4Source)) return Option.none();

				const fileName = `${video.name}.mp4`;
				const downloadUrl = yield* signDownload(src.getFileKey(), fileName);
				return Option.some({ fileName, downloadUrl });
			}),

			getThumbnailURL: Effect.fn("Videos.getThumbnailURL")(function* (
				videoId: Video.VideoId,
			) {
				const maybeVideo = yield* policy.getViewableById(videoId);
				if (Option.isNone(maybeVideo)) return Option.none();
				const [video] = maybeVideo.value;
				return yield* getThumbnailURLForVideo(video);
			}),

			getThumbnailURLs: Effect.fn("Videos.getThumbnailURLs")(function* (
				videoIds: ReadonlyArray<Video.VideoId>,
			) {
				const loaded = yield* repo.getByIds(videoIds);
				const policyExits = yield* policy.canViewLoadedBulk(loaded);
				const viewableById = new Map(
					Arr.zipWith(
						loaded,
						policyExits,
						([video], exit) => [video.id, { video, exit }] as const,
					),
				);

				return yield* Effect.forEach(
					videoIds,
					(videoId) => {
						const entry = viewableById.get(videoId);
						if (!entry)
							return Effect.succeed(Exit.succeed(Option.none<string>()));
						return Exit.matchEffect(entry.exit, {
							onFailure: (cause) => {
								const failure = Cause.failureOption(cause);
								if (Option.isNone(failure))
									return Effect.die(Cause.squash(cause));
								if (failure.value._tag === "DatabaseError")
									return Effect.fail(failure.value);
								return Effect.succeed(Exit.fail(failure.value));
							},
							onSuccess: () =>
								getThumbnailURLForVideo(entry.video).pipe(
									Effect.catchTag("StorageError", (error) =>
										Effect.logWarning("Thumbnail lookup failed", {
											videoId: entry.video.id,
											error,
										}).pipe(Effect.as(Option.none<string>())),
									),
									Effect.map((url) => Exit.succeed(url)),
								),
						});
					},
					{ concurrency: 10 },
				);
			}),

			getAnalytics: Effect.fn("Videos.getAnalytics")(function* (
				videoId: Video.VideoId,
			) {
				const [result] = yield* getAnalyticsBulkInternal([videoId]);
				if (!result) return { count: 0 };
				return yield* Exit.matchEffect(result, {
					onSuccess: (value) => Effect.succeed(value),
					onFailure: (error) => Effect.fail(error),
				});
			}),
			getAnalyticsBulk: getAnalyticsBulkInternal,
			getAnalyticsBulkForOwner,
		};
	}),
	dependencies: [
		VideosPolicy.Default,
		VideosRepo.Default,
		Database.Default,
		StorageService.Default,
		Tinybird.Default,
	],
}) {}
