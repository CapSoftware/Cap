import { randomUUID } from "node:crypto";
import { nanoId } from "@cap/database/helpers";
import * as Db from "@cap/database/schema";
import { type User, Video } from "@cap/web-domain";
import * as Dz from "drizzle-orm";
import { Effect, Option } from "effect";
import type { Schema } from "effect/Schema";
import { Database } from "../Database.ts";

export type CreateVideoInput = Omit<
	Schema.Type<typeof Video.Video>,
	| "id"
	| "createdAt"
	| "updatedAt"
	| "linkExpiresAt"
	| "linkExpiryAction"
	| "linkExpiredAt"
> &
	Pick<typeof Db.videos.$inferInsert, "isScreenshot" | "settings"> & {
		password?: string;
		importSource?: Video.ImportSource;
	};

export class VideosRepo extends Effect.Service<VideosRepo>()("VideosRepo", {
	effect: Effect.gen(function* () {
		const db = yield* Database;

		/**
		 * Gets a `Video` and its accompanying password if available.
		 *
		 * The password is returned separately as the `Video` class is client-safe
		 */
		const decodeRow = (v: typeof Db.videos.$inferSelect) =>
			[
				Video.Video.decodeSync({
					...v,
					bucketId: v.bucket,
					storageIntegrationId: v.storageIntegrationId,
					linkExpiresAt: v.linkExpiresAt ? v.linkExpiresAt.toISOString() : null,
					linkExpiryAction: v.linkExpiryAction ?? null,
					linkExpiredAt: v.linkExpiredAt ? v.linkExpiredAt.toISOString() : null,
					createdAt: v.createdAt.toISOString(),
					updatedAt: v.updatedAt.toISOString(),
					metadata: v.metadata as any,
				}),
				Option.fromNullable(v.password),
			] as const;

		const getById = (id: Video.VideoId) =>
			Effect.gen(function* () {
				const [video] = yield* db.use((db) =>
					db.select().from(Db.videos).where(Dz.eq(Db.videos.id, id)),
				);

				return Option.fromNullable(video).pipe(Option.map(decodeRow));
			});

		const getByIds = (ids: ReadonlyArray<Video.VideoId>) =>
			ids.length === 0
				? Effect.succeed([])
				: db
						.use((db) =>
							db
								.select()
								.from(Db.videos)
								.where(Dz.inArray(Db.videos.id, [...new Set(ids)])),
						)
						.pipe(Effect.map((rows) => rows.map(decodeRow)));

		const isLinkOpenToAnyone = (id: Video.VideoId) =>
			db.use(async (database) => {
				const [row] = await database
					.select({
						videoSettings: Db.videos.settings,
						organizationSettings: Db.organizations.settings,
					})
					.from(Db.videos)
					.innerJoin(
						Db.organizations,
						Dz.eq(Db.videos.orgId, Db.organizations.id),
					)
					.where(Dz.eq(Db.videos.id, id))
					.limit(1);
				return row
					? Video.isLinkOpenToAnyone(
							row.videoSettings,
							row.organizationSettings,
						)
					: false;
			});

		const hasViewerGrant = (id: Video.VideoId, email: string) =>
			db.use(async (database) => {
				const [grant] = await database
					.select({ id: Db.videoViewerGrants.id })
					.from(Db.videoViewerGrants)
					.where(
						Dz.and(
							Dz.eq(Db.videoViewerGrants.videoId, id),
							Dz.eq(Db.videoViewerGrants.email, email.trim().toLowerCase()),
							Dz.isNull(Db.videoViewerGrants.revokedAt),
						),
					)
					.limit(1);
				return Boolean(grant);
			});

		const prepareDelete = (id: Video.VideoId, ownerId: User.UserId) =>
			db.use((database) =>
				database.transaction(async (tx) => {
					const now = new Date();
					const retired = {
						generation: randomUUID(),
						state: "source-blocked" as const,
						attemptId: null,
						leaseExpiresAt: null,
						nextRetryAt: now,
						workflowRunId: null,
						remoteJobId: null,
						errorCode: "video-deleting",
						errorMessage: "Recording deletion is in progress.",
						updatedAt: now,
					};
					await tx
						.insert(Db.videoProcessingJobs)
						.values({ videoId: id, ownerId, createdAt: now, ...retired })
						.onDuplicateKeyUpdate({ set: retired });
					const [video] = await tx
						.select({ ownerId: Db.videos.ownerId })
						.from(Db.videos)
						.where(Dz.eq(Db.videos.id, id))
						.for("update");
					if (!video || video.ownerId !== ownerId) {
						throw new Error("Video owner changed before deletion");
					}
				}),
			);

		const prepareDeleteExpired = (
			id: Video.VideoId,
			ownerId: User.UserId,
			now: Date,
		) =>
			db.use((database) =>
				database.transaction(async (tx) => {
					const [video] = await tx
						.select({
							ownerId: Db.videos.ownerId,
							linkExpiresAt: Db.videos.linkExpiresAt,
							linkExpiryAction: Db.videos.linkExpiryAction,
						})
						.from(Db.videos)
						.where(Dz.eq(Db.videos.id, id))
						.for("update");
					if (
						!video ||
						video.ownerId !== ownerId ||
						video.linkExpiryAction !== "delete" ||
						!video.linkExpiresAt ||
						video.linkExpiresAt.getTime() > now.getTime()
					) {
						return false;
					}
					const retired = {
						generation: randomUUID(),
						state: "source-blocked" as const,
						attemptId: null,
						leaseExpiresAt: null,
						nextRetryAt: now,
						workflowRunId: null,
						remoteJobId: null,
						errorCode: "video-deleting",
						errorMessage: "Recording deletion is in progress.",
						updatedAt: now,
					};
					await tx
						.insert(Db.videoProcessingJobs)
						.values({ videoId: id, ownerId, createdAt: now, ...retired })
						.onDuplicateKeyUpdate({ set: retired });
					return true;
				}),
			);

		const deferDeleteExpiredRetry = (
			id: Video.VideoId,
			now: Date,
			retryAt: Date,
		) =>
			db.use((database) =>
				database
					.update(Db.videoProcessingJobs)
					.set({
						nextRetryAt: retryAt,
						updatedAt: now,
					})
					.where(
						Dz.and(
							Dz.eq(Db.videoProcessingJobs.videoId, id),
							Dz.eq(Db.videoProcessingJobs.errorCode, "video-deleting"),
						),
					),
			);

		const delete_ = (id: Video.VideoId, ownerId?: User.UserId) =>
			db.use(async (db) => {
				await db.transaction(async (db) => {
					await db
						.delete(Db.videoProcessingJobs)
						.where(Dz.eq(Db.videoProcessingJobs.videoId, id));
					if (ownerId) {
						const [video] = await db
							.select({ ownerId: Db.videos.ownerId })
							.from(Db.videos)
							.where(Dz.eq(Db.videos.id, id))
							.for("update");
						if (!video || video.ownerId !== ownerId) {
							throw new Error("Video owner changed during deletion");
						}
					}
					await Promise.all([
						db
							.delete(Db.sharedVideos)
							.where(Dz.eq(Db.sharedVideos.videoId, id)),
						db.delete(Db.spaceVideos).where(Dz.eq(Db.spaceVideos.videoId, id)),
						db
							.delete(Db.notifications)
							.where(Dz.eq(Db.notifications.videoId, id)),
						db.delete(Db.comments).where(Dz.eq(Db.comments.videoId, id)),
						db
							.delete(Db.videoViewerGrants)
							.where(Dz.eq(Db.videoViewerGrants.videoId, id)),
						db.delete(Db.videoEdits).where(Dz.eq(Db.videoEdits.videoId, id)),
						db.delete(Db.importedVideos).where(Dz.eq(Db.importedVideos.id, id)),
						db.delete(Db.videos).where(Dz.eq(Db.videos.id, id)),
						db
							.delete(Db.videoUploads)
							.where(Dz.eq(Db.videoUploads.videoId, id)),
					]);
				});
			});

		const create = (
			data: CreateVideoInput,
			options?: {
				id?: Video.VideoId;
				initialUpload?: Omit<typeof Db.videoUploads.$inferInsert, "videoId">;
			},
		) =>
			Effect.gen(function* () {
				const id = options?.id ?? Video.VideoId.make(nanoId());

				yield* db.use((db) =>
					db.transaction(async (db) => {
						const {
							createdAt: _createdAt,
							updatedAt: _updatedAt,
							id: _id,
							linkExpiresAt: _linkExpiresAt,
							linkExpiryAction: _linkExpiryAction,
							linkExpiredAt: _linkExpiredAt,
							...insertData
						} = data as CreateVideoInput & {
							createdAt?: unknown;
							updatedAt?: unknown;
							id?: unknown;
							linkExpiresAt?: unknown;
							linkExpiryAction?: unknown;
							linkExpiredAt?: unknown;
						};
						await db.insert(Db.videos).values([
							{
								...insertData,
								id,
								orgId: data.orgId,
								bucket: Option.getOrNull(data.bucketId ?? Option.none()),
								storageIntegrationId: Option.getOrNull(
									data.storageIntegrationId ?? Option.none(),
								),
								metadata: Option.getOrNull(data.metadata ?? Option.none()),
								transcriptionStatus: Option.getOrNull(
									data.transcriptionStatus ?? Option.none(),
								),
								folderId: Option.getOrNull(data.folderId ?? Option.none()),
								width: Option.getOrNull(data.width ?? Option.none()),
								height: Option.getOrNull(data.height ?? Option.none()),
								duration: Option.getOrNull(data.duration ?? Option.none()),
							},
						]);

						if (data.importSource)
							await db.insert(Db.importedVideos).values([
								{
									id,
									orgId: data.orgId,
									source: data.importSource.source,
									sourceId: data.importSource.id,
								},
							]);

						if (options?.initialUpload)
							await db.insert(Db.videoUploads).values({
								videoId: id,
								...options.initialUpload,
							});
					}),
				);

				return id;
			});

		return {
			getById,
			getByIds,
			hasViewerGrant,
			isLinkOpenToAnyone,
			prepareDelete,
			prepareDeleteExpired,
			deferDeleteExpiredRetry,
			delete: delete_,
			create,
		};
	}),
	dependencies: [Database.Default],
}) {}
