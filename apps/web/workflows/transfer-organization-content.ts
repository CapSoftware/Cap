import { isDeepStrictEqual } from "node:util";
import { db } from "@cap/database";
import * as Db from "@cap/database/schema";
import type { VideoMetadata } from "@cap/database/types";
import { Storage } from "@cap/web-backend/src/Storage/index";
import {
	Folder,
	Organisation,
	S3Bucket,
	Space,
	Storage as StorageDomain,
	User,
	Video,
} from "@cap/web-domain";
import { and, eq, inArray, isNull, like, notInArray, sql } from "drizzle-orm";
import { Option } from "effect";
import { FatalError, RetryableError } from "workflow";
import {
	claimLoomOriginal,
	releaseLoomOriginal,
	withLoomOriginalClaim,
} from "@/lib/claim-loom-original";
import {
	CONTENT_TRANSFER_KIND,
	type ContentTransferFolderPlan,
	type ContentTransferPayload,
	type ContentTransferProgress,
	type ContentTransferUploadPhase,
	type ContentTransferVideoPlan,
	canReclaimLoomOriginal,
	getContentTransferLoomKeys,
	getContentTransferStorageBlockReason,
	isContentTransferProgress,
	MAX_CONTENT_TRANSFER_FOLDERS,
	MAX_CONTENT_TRANSFER_VIDEOS,
	matchesReviewedDestination,
	moveContentTransferSourceKeys,
} from "@/lib/content-transfer";
import { enqueueVideoStorageNameSync } from "@/lib/sync-video-storage-names";
import { runWorkflowPromise } from "@/lib/workflow-runtime";

const CONTENT_TRANSFER_UPLOAD_PHASES = new Set<ContentTransferUploadPhase>([
	"uploading",
	"processing",
	"generating_thumbnail",
	"complete",
	"error",
]);

function parsePayload(value: unknown): ContentTransferPayload {
	if (!value || typeof value !== "object") {
		throw new FatalError("Content transfer payload is invalid");
	}
	const payload = value as Partial<ContentTransferPayload>;
	if (
		payload.version !== 1 ||
		!payload.organizationId ||
		!payload.requestedByUserId ||
		!payload.targetUserId ||
		!payload.targetEmail ||
		!payload.sourceRootFolderId ||
		!payload.source ||
		!Array.isArray(payload.sourceFolderIds) ||
		!Array.isArray(payload.folderPlan) ||
		!Array.isArray(payload.videoPlan)
	) {
		throw new FatalError("Content transfer payload is incomplete");
	}
	if (
		(payload.source.type !== "organization" &&
			payload.source.type !== "space") ||
		(payload.source.type === "space" && !payload.source.spaceId)
	) {
		throw new FatalError("Content transfer source is invalid");
	}
	if (
		payload.sourceFolderIds.length === 0 ||
		payload.sourceFolderIds.length > MAX_CONTENT_TRANSFER_FOLDERS ||
		payload.folderPlan.length !== payload.sourceFolderIds.length ||
		payload.videoPlan.length > MAX_CONTENT_TRANSFER_VIDEOS
	) {
		throw new FatalError("Content transfer payload exceeds its bounds");
	}
	const sourceFolderIds = new Set(payload.sourceFolderIds);
	const destinationFolderIds = new Set<string>();
	for (const plan of payload.folderPlan) {
		if (
			!plan ||
			typeof plan !== "object" ||
			!plan.sourceFolderId ||
			!sourceFolderIds.has(plan.sourceFolderId) ||
			(plan.sourceParentId !== null &&
				typeof plan.sourceParentId !== "string") ||
			typeof plan.sourcePublic !== "boolean" ||
			!plan.destinationFolderId ||
			(plan.destinationParentId !== null &&
				typeof plan.destinationParentId !== "string") ||
			!plan.name ||
			!(["normal", "blue", "red", "yellow"] as const).includes(plan.color) ||
			typeof plan.create !== "boolean"
		) {
			throw new FatalError("Content transfer folder plan is invalid");
		}
		if (destinationFolderIds.has(plan.destinationFolderId)) {
			throw new FatalError("Content transfer destinations are not unique");
		}
		destinationFolderIds.add(plan.destinationFolderId);
	}
	if (
		!sourceFolderIds.has(payload.sourceRootFolderId) ||
		new Set(payload.folderPlan.map((plan) => plan.sourceFolderId)).size !==
			payload.sourceFolderIds.length
	) {
		throw new FatalError("Content transfer source folders are inconsistent");
	}
	const videoIds = new Set<string>();
	const membershipIds = new Set<string>();
	for (const item of payload.videoPlan) {
		if (
			!item ||
			typeof item !== "object" ||
			!item.videoId ||
			!item.name ||
			!item.sourceOwnerId ||
			!item.sourceMembershipId ||
			!sourceFolderIds.has(item.sourceFolderId) ||
			!destinationFolderIds.has(item.destinationFolderId) ||
			(item.sourceUploadPhase !== null &&
				!CONTENT_TRANSFER_UPLOAD_PHASES.has(item.sourceUploadPhase))
		) {
			throw new FatalError("Content transfer video plan is invalid");
		}
		if (
			videoIds.has(item.videoId) ||
			membershipIds.has(item.sourceMembershipId)
		) {
			throw new FatalError("Content transfer video plan contains duplicates");
		}
		videoIds.add(item.videoId);
		membershipIds.add(item.sourceMembershipId);
	}
	return payload as ContentTransferPayload;
}

function canManageContentTransfer(role: string | null | undefined) {
	return role === "owner" || role === "admin";
}

function makeStorageVideo(input: {
	id: string;
	ownerId: string;
	orgId: string;
	bucketId: string | null;
	storageIntegrationId: string | null;
}) {
	return Video.Video.make({
		id: Video.VideoId.make(input.id),
		ownerId: User.UserId.make(input.ownerId),
		orgId: Organisation.OrganisationId.make(input.orgId),
		name: "Content transfer",
		public: false,
		source: { type: "MediaConvert" },
		metadata: Option.none(),
		bucketId: Option.fromNullable(input.bucketId).pipe(
			Option.map(S3Bucket.S3BucketId.make),
		),
		storageIntegrationId: Option.fromNullable(input.storageIntegrationId).pipe(
			Option.map(StorageDomain.StorageIntegrationId.make),
		),
		folderId: Option.none(),
		transcriptionStatus: Option.none(),
		width: Option.none(),
		height: Option.none(),
		duration: Option.none(),
		createdAt: new Date(0),
		updatedAt: new Date(0),
	});
}

function initialProgress(
	payload: ContentTransferPayload,
): ContentTransferProgress {
	return {
		phase: "queued",
		totalVideos: payload.videoPlan.length,
		processedVideos: 0,
		transferredVideos: 0,
		alreadyOwnedVideos: 0,
		copiedObjects: 0,
		currentVideoId: null,
		removedSourceFolder: false,
		cleanupWarnings: [],
	};
}

async function claimOperation(operationId: string) {
	"use step";

	return db().transaction(async (tx) => {
		const [operation] = await tx
			.select()
			.from(Db.agentApiOperations)
			.where(eq(Db.agentApiOperations.id, operationId))
			.limit(1)
			.for("update");
		if (!operation)
			throw new FatalError("Content transfer operation not found");
		if (operation.kind !== CONTENT_TRANSFER_KIND) {
			throw new FatalError("Operation is not a content transfer");
		}
		if (operation.state !== "queued") return null;
		const payload = parsePayload(operation.payload);
		const organizationId = Organisation.OrganisationId.make(
			payload.organizationId,
		);
		const requestedByUserId = User.UserId.make(payload.requestedByUserId);
		const targetUserId = User.UserId.make(payload.targetUserId);
		if (
			operation.userId !== payload.requestedByUserId ||
			operation.resourceId !== payload.organizationId
		) {
			throw new FatalError("Content transfer operation scope is invalid");
		}

		const [[organization], [actorMembership], [targetMembership]] =
			await Promise.all([
				tx
					.select({ ownerId: Db.organizations.ownerId })
					.from(Db.organizations)
					.where(
						and(
							eq(Db.organizations.id, organizationId),
							isNull(Db.organizations.tombstoneAt),
						),
					)
					.limit(1),
				tx
					.select({ role: Db.organizationMembers.role })
					.from(Db.organizationMembers)
					.where(
						and(
							eq(Db.organizationMembers.organizationId, organizationId),
							eq(Db.organizationMembers.userId, requestedByUserId),
						),
					)
					.limit(1),
				tx
					.select({ id: Db.organizationMembers.id })
					.from(Db.organizationMembers)
					.where(
						and(
							eq(Db.organizationMembers.organizationId, organizationId),
							eq(Db.organizationMembers.userId, targetUserId),
						),
					)
					.limit(1),
			]);
		if (!organization) throw new FatalError("Organization not found");
		const actorIsManager =
			organization.ownerId === payload.requestedByUserId ||
			canManageContentTransfer(actorMembership?.role);
		if (!actorIsManager) {
			throw new FatalError("The requesting user is no longer an administrator");
		}
		if (organization.ownerId !== payload.targetUserId && !targetMembership) {
			throw new FatalError("The destination user is no longer a member");
		}

		await tx
			.update(Db.agentApiOperations)
			.set({
				state: "running",
				result: initialProgress(payload),
				updatedAt: new Date(),
			})
			.where(
				and(
					eq(Db.agentApiOperations.id, operationId),
					eq(Db.agentApiOperations.state, "queued"),
				),
			);
		return payload;
	});
}

async function verifySourceSnapshot(payload: ContentTransferPayload) {
	"use step";

	const organizationId = Organisation.OrganisationId.make(
		payload.organizationId,
	);
	const sourceFolderIds = payload.sourceFolderIds.map((id) =>
		Folder.FolderId.make(id),
	);
	const sourceSpaceId =
		payload.source.type === "organization"
			? organizationId
			: Space.SpaceId.make(payload.source.spaceId);
	if (payload.source.type === "space") {
		const [sourceSpace] = await db()
			.select({ id: Db.spaces.id })
			.from(Db.spaces)
			.where(
				and(
					eq(Db.spaces.id, sourceSpaceId),
					eq(Db.spaces.organizationId, organizationId),
				),
			)
			.limit(1);
		if (!sourceSpace) throw new FatalError("Source space no longer exists");
	}

	const currentFolders = await db()
		.select({
			id: Db.folders.id,
			name: Db.folders.name,
			parentId: Db.folders.parentId,
			color: Db.folders.color,
			public: Db.folders.public,
		})
		.from(Db.folders)
		.where(
			and(
				inArray(Db.folders.id, sourceFolderIds),
				eq(Db.folders.organizationId, organizationId),
				eq(Db.folders.spaceId, sourceSpaceId),
			),
		);
	if (currentFolders.length !== payload.folderPlan.length) {
		throw new FatalError("Source folder hierarchy changed after review");
	}
	const currentById = new Map(
		currentFolders.map((folder) => [folder.id as string, folder]),
	);
	for (const plan of payload.folderPlan) {
		const current = currentById.get(plan.sourceFolderId);
		if (
			!current ||
			current.name !== plan.name ||
			current.parentId !== plan.sourceParentId ||
			current.color !== plan.color ||
			current.public !== plan.sourcePublic
		) {
			throw new FatalError("Source folder hierarchy changed after review");
		}
	}
}

function runningTransfer(operationId: string) {
	return and(
		eq(Db.agentApiOperations.id, operationId),
		eq(Db.agentApiOperations.state, "running"),
	);
}

async function setOperationProgress(
	operationId: string,
	progress: ContentTransferProgress,
	database: Pick<ReturnType<typeof db>, "update"> = db(),
) {
	await database
		.update(Db.agentApiOperations)
		.set({ result: progress, updatedAt: new Date() })
		.where(runningTransfer(operationId));
}

function recipientFolders(payload: ContentTransferPayload) {
	return and(
		eq(
			Db.folders.organizationId,
			Organisation.OrganisationId.make(payload.organizationId),
		),
		eq(Db.folders.createdById, User.UserId.make(payload.targetUserId)),
		isNull(Db.folders.spaceId),
	);
}

function reviewedDestinationPath(
	plans: ContentTransferFolderPlan[],
	destinationFolderId: string,
) {
	const path = new Map<Folder.FolderId, ContentTransferFolderPlan>();
	let nextId: string | null = destinationFolderId;
	for (let i = plans.length - 1; i >= 0 && nextId; i--) {
		const plan = plans[i];
		if (plan?.destinationFolderId !== nextId) continue;
		path.set(Folder.FolderId.make(nextId), plan);
		nextId = plan.destinationParentId;
	}
	if (nextId) throw new FatalError("The destination folder plan is incomplete");
	return path;
}

async function requiredDestinations(
	tx: Pick<ReturnType<typeof db>, "select">,
	payload: ContentTransferPayload,
) {
	const memberships =
		payload.source.type === "organization" ? Db.sharedVideos : Db.spaceVideos;
	const candidates = payload.videoPlan.filter(
		(item) => item.sourceOwnerId !== payload.targetUserId,
	);
	const retained = await tx
		.select({
			id: Db.videos.id,
			rawFileKey: sql<
				string | null
			>`JSON_UNQUOTE(JSON_EXTRACT(${Db.videos.metadata}, '$.loomDeferredProcessing.rawFileKey'))`,
		})
		.from(Db.videos)
		.innerJoin(Db.folders, eq(Db.folders.id, Db.videos.folderId))
		.leftJoin(
			memberships,
			and(
				eq(memberships.videoId, Db.videos.id),
				inArray(
					memberships.id,
					candidates.map((item) => item.sourceMembershipId),
				),
			),
		)
		.where(
			and(
				inArray(
					Db.videos.id,
					candidates.map((item) => Video.VideoId.make(item.videoId)),
				),
				eq(Db.videos.ownerId, User.UserId.make(payload.targetUserId)),
				eq(
					Db.videos.orgId,
					Organisation.OrganisationId.make(payload.organizationId),
				),
				recipientFolders(payload),
				isNull(memberships.id),
			),
		);
	const placed = new Set<string>(
		retained
			.filter(({ id, rawFileKey }) =>
				rawFileKey?.startsWith(`${payload.targetUserId}/${id}/`),
			)
			.map(({ id }) => id),
	);

	const parents = new Set(
		payload.folderPlan.map((plan) => plan.destinationParentId),
	);
	const withVideos = new Set(
		payload.videoPlan.map((item) => item.destinationFolderId),
	);
	const required = new Set<string>();
	for (const item of payload.videoPlan) {
		if (!placed.has(item.videoId)) required.add(item.destinationFolderId);
	}
	// The plan is parent-first. Preserve empty folders and every ancestor of a needed destination.
	for (const plan of payload.folderPlan.toReversed()) {
		const id = plan.destinationFolderId;
		if (!parents.has(id) && !withVideos.has(id)) required.add(id);
		if (required.has(id) && plan.destinationParentId)
			required.add(plan.destinationParentId);
	}
	return required;
}

async function createDestinationFolders(
	operationId: string,
	payload: ContentTransferPayload,
	progress: ContentTransferProgress,
) {
	"use step";

	const nextProgress = { ...progress, phase: "creating_folders" as const };
	await setOperationProgress(operationId, nextProgress);
	await db().transaction(async (tx) => {
		const organizationId = Organisation.OrganisationId.make(
			payload.organizationId,
		);
		const targetUserId = User.UserId.make(payload.targetUserId);
		let required: Set<string> | undefined;
		for (const plan of payload.folderPlan) {
			if (required && !required.has(plan.destinationFolderId)) continue;
			const destinationFolderId = Folder.FolderId.make(
				plan.destinationFolderId,
			);
			const destinationParentId = plan.destinationParentId
				? Folder.FolderId.make(plan.destinationParentId)
				: null;
			const [existing] = await tx
				.select({
					id: Db.folders.id,
					name: Db.folders.name,
					parentId: Db.folders.parentId,
					organizationId: Db.folders.organizationId,
					createdById: Db.folders.createdById,
					spaceId: Db.folders.spaceId,
					public: Db.folders.public,
				})
				.from(Db.folders)
				.where(eq(Db.folders.id, destinationFolderId))
				.limit(1)
				.for("update");
			if (existing || !plan.create) {
				if (
					existing &&
					existing.organizationId === organizationId &&
					existing.createdById === targetUserId &&
					existing.spaceId === null &&
					!existing.public &&
					matchesReviewedDestination(existing, plan)
				)
					continue;
				required ??= await requiredDestinations(tx, payload);
				if (!required.has(plan.destinationFolderId)) continue;
				throw new FatalError(
					existing
						? "A destination folder changed after review"
						: "A destination folder was removed after review",
				);
			}

			const parentCondition = destinationParentId
				? eq(Db.folders.parentId, destinationParentId)
				: isNull(Db.folders.parentId);
			const [nameConflict] = await tx
				.select({ id: Db.folders.id })
				.from(Db.folders)
				.where(
					and(
						eq(Db.folders.organizationId, organizationId),
						eq(Db.folders.createdById, targetUserId),
						isNull(Db.folders.spaceId),
						parentCondition,
						eq(Db.folders.name, plan.name),
					),
				)
				.limit(1);
			if (nameConflict) {
				required ??= await requiredDestinations(tx, payload);
				if (!required.has(plan.destinationFolderId)) continue;
				throw new FatalError(
					"A matching destination folder was created after review",
				);
			}

			await tx.insert(Db.folders).values({
				id: destinationFolderId,
				name: plan.name,
				color: plan.color,
				public: false,
				organizationId,
				createdById: targetUserId,
				parentId: destinationParentId,
				spaceId: null,
			});
		}
	});
	return nextProgress;
}

async function listObjectsForOwner(input: {
	videoId: string;
	ownerId: string;
	organizationId: string;
	bucketId: string | null;
	storageIntegrationId: string | null;
}) {
	const [bucket] = await Storage.getAccessForVideo(
		makeStorageVideo({
			id: input.videoId,
			ownerId: input.ownerId,
			orgId: input.organizationId,
			bucketId: input.bucketId,
			storageIntegrationId: input.storageIntegrationId,
		}),
	).pipe(runWorkflowPromise);
	const prefix = `${input.ownerId}/${input.videoId}/`;
	const objects: Array<{ key: string; size: number }> = [];
	let continuationToken: string | undefined;
	do {
		const page = await bucket
			.listObjects({ prefix, maxKeys: 1_000, continuationToken })
			.pipe(runWorkflowPromise);
		for (const object of page.Contents ?? []) {
			if (!object.Key) continue;
			let size = object.Size;
			if (size === undefined) {
				const head = await bucket
					.headObject(object.Key)
					.pipe(runWorkflowPromise);
				size = head.ContentLength;
			}
			if (size === undefined) {
				throw new FatalError(`Unable to verify source object ${object.Key}`);
			}
			objects.push({ key: object.Key, size });
		}
		continuationToken = page.IsTruncated
			? page.NextContinuationToken
			: undefined;
	} while (continuationToken);
	return { bucket, prefix, objects };
}

type MediaTransfer =
	| { mode: "transfer"; claimToken?: string }
	| { mode: "replay" }
	| {
			mode: "cleanup";
			deferred: NonNullable<VideoMetadata["loomDeferredProcessing"]>;
	  };

async function copyAndVerifyObjects({
	payload,
	item,
	media,
}: {
	payload: ContentTransferPayload;
	item: ContentTransferVideoPlan;
	media: MediaTransfer;
}) {
	const listed = await listObjectsForOwner({
		videoId: item.videoId,
		ownerId: item.sourceOwnerId,
		organizationId: payload.organizationId,
		bucketId: item.bucketId,
		storageIntegrationId: item.storageIntegrationId,
	});
	const destination = await listObjectsForOwner({
		videoId: item.videoId,
		ownerId: payload.targetUserId,
		organizationId: payload.organizationId,
		bucketId: item.bucketId,
		storageIntegrationId: item.storageIntegrationId,
	});
	const allowDestinationSuperset = media.mode !== "transfer";
	const destinationSizes = new Map(
		destination.objects.map((object) => [object.key, object.size]),
	);
	if (listed.objects.length === 0 || media.mode === "cleanup") {
		if (!allowDestinationSuperset || destinationSizes.size === 0) {
			throw new FatalError(`No media objects were found for ${item.name}`);
		}
		const converted =
			media.mode === "cleanup" &&
			media.deferred.status === "complete" &&
			(destinationSizes.get(`${destination.prefix}result.mp4`) ?? 0) > 0;
		const objects = listed.objects.filter(({ key, size }) => {
			const destinationKey = key.replace(listed.prefix, destination.prefix);
			const destinationSize = destinationSizes.get(destinationKey);
			if (destinationSize === size) return true;
			if (!converted) return false;
			if (destinationKey === media.deferred.rawFileKey) {
				return (
					destinationSize === undefined && destinationKey.endsWith(".webm")
				);
			}
			return (
				destinationKey ===
					`${destination.prefix}screenshot/screen-capture.jpg` &&
				(destinationSize ?? 0) > 0
			);
		});
		return {
			...listed,
			objects,
			copiedObjects: 0,
			skippedCleanup: objects.length !== listed.objects.length,
		};
	}
	const expectedDestinationKeys = new Set(
		listed.objects.map((object) =>
			object.key.replace(listed.prefix, destination.prefix),
		),
	);
	if (
		!allowDestinationSuperset &&
		destination.objects.some(
			(object) => !expectedDestinationKeys.has(object.key),
		)
	) {
		throw new FatalError(`Destination media conflicts with ${item.name}`);
	}
	let copiedObjects = 0;
	// A retry can take over the claim as soon as the batch releases its lock, even after a failed write.
	const copyBatch = (chunk: typeof listed.objects) =>
		Promise.allSettled(
			chunk.map(async (object) => {
				const destinationKey = object.key.replace(
					listed.prefix,
					destination.prefix,
				);
				const existingSize = destinationSizes.get(destinationKey) ?? null;
				if (existingSize === object.size) return 0;

				await listed.bucket
					.copyObject(
						`${listed.bucket.bucketName}/${object.key}`,
						destinationKey,
					)
					.pipe(runWorkflowPromise);
				const destinationHead = await listed.bucket
					.headObject(destinationKey)
					.pipe(runWorkflowPromise);
				if (destinationHead.ContentLength !== object.size) {
					throw new FatalError(`Copied object size mismatch for ${item.name}`);
				}
				return 1;
			}),
		);
	const claimToken = media.mode === "transfer" && media.claimToken;
	for (let index = 0; index < listed.objects.length; index += 4) {
		const chunk = listed.objects.slice(index, index + 4);
		const copied = claimToken
			? await withLoomOriginalClaim(
					Video.VideoId.make(item.videoId),
					User.UserId.make(item.sourceOwnerId),
					claimToken,
					() => copyBatch(chunk),
				)
			: await copyBatch(chunk);
		if (!copied) {
			throw new RetryableError(
				`Loom original changed while copying ${item.name}`,
			);
		}
		for (const result of copied) {
			if (result.status === "rejected") throw result.reason;
			copiedObjects += result.value;
		}
	}
	return { ...listed, copiedObjects, skippedCleanup: false };
}

async function getCurrentVideo(item: ContentTransferVideoPlan) {
	const [video] = await db()
		.select({
			id: Db.videos.id,
			ownerId: Db.videos.ownerId,
			orgId: Db.videos.orgId,
			bucketId: Db.videos.bucket,
			bucketOwnerId: Db.s3Buckets.ownerId,
			bucketOrganizationId: Db.s3Buckets.organizationId,
			storageIntegrationId: Db.videos.storageIntegrationId,
			storageIntegrationOwnerId: Db.storageIntegrations.ownerId,
			storageIntegrationOrganizationId: Db.storageIntegrations.organizationId,
			uploadPhase: Db.videoUploads.phase,
			metadata: Db.videos.metadata,
			source: Db.videos.source,
		})
		.from(Db.videos)
		.leftJoin(Db.s3Buckets, eq(Db.videos.bucket, Db.s3Buckets.id))
		.leftJoin(
			Db.storageIntegrations,
			eq(Db.videos.storageIntegrationId, Db.storageIntegrations.id),
		)
		.leftJoin(Db.videoUploads, eq(Db.videos.id, Db.videoUploads.videoId))
		.where(eq(Db.videos.id, Video.VideoId.make(item.videoId)))
		.limit(1);
	return video;
}

export async function transferOneVideo(
	operationId: string,
	payload: ContentTransferPayload,
	item: ContentTransferVideoPlan,
	progress: ContentTransferProgress,
) {
	"use step";
	const current = await getCurrentVideo(item);
	if (!current || current.orgId !== payload.organizationId) {
		throw new FatalError(`Cap ${item.name} is no longer in this organization`);
	}
	if (
		current.ownerId !== item.sourceOwnerId &&
		current.ownerId !== payload.targetUserId
	) {
		throw new FatalError(`Ownership changed for ${item.name}`);
	}
	const ownerChanged = current.ownerId !== payload.targetUserId;
	const deferred = current.metadata?.loomDeferredProcessing;
	const receivedLoom =
		!ownerChanged &&
		item.sourceOwnerId !== payload.targetUserId &&
		deferred?.rawFileKey.startsWith(`${payload.targetUserId}/${item.videoId}/`)
			? deferred
			: undefined;
	if (
		ownerChanged &&
		deferred?.status === "started" &&
		(current.uploadPhase || !canReclaimLoomOriginal(deferred.startedAt))
	) {
		throw new RetryableError(`Loom conversion is running for ${item.name}`);
	}
	if (
		current.bucketId !== item.bucketId ||
		current.storageIntegrationId !== item.storageIntegrationId ||
		(!receivedLoom && current.uploadPhase !== item.sourceUploadPhase)
	) {
		throw new FatalError(`Storage changed for ${item.name}`);
	}
	if (
		!receivedLoom &&
		current.uploadPhase &&
		current.uploadPhase !== "complete"
	) {
		throw new FatalError(`Cap ${item.name} is not ready to transfer`);
	}
	const storageBlockReason = getContentTransferStorageBlockReason({
		sourceOwnerId: current.ownerId,
		targetUserId: payload.targetUserId,
		organizationId: payload.organizationId,
		bucketId: current.bucketId,
		bucketOwnerId: current.bucketOwnerId,
		bucketOrganizationId: current.bucketOrganizationId,
		storageIntegrationId: current.storageIntegrationId,
		storageIntegrationOwnerId: current.storageIntegrationOwnerId,
		storageIntegrationOrganizationId: current.storageIntegrationOrganizationId,
	});
	if (storageBlockReason) throw new FatalError(storageBlockReason);

	if (!ownerChanged) {
		return moveVideo(
			operationId,
			payload,
			item,
			progress,
			current,
			receivedLoom
				? { mode: "cleanup", deferred: receivedLoom }
				: { mode: "replay" },
		);
	}
	if (!deferred || deferred.status === "complete") {
		return moveVideo(operationId, payload, item, progress, current, {
			mode: "transfer",
		});
	}
	const token = await claimLoomOriginal(current.id, current.ownerId, {
		operationId,
		deferred,
	});
	if (!token)
		throw new RetryableError(`Loom original is busy for ${item.name}`);
	try {
		return await moveVideo(operationId, payload, item, progress, current, {
			mode: "transfer",
			claimToken: token,
		});
	} catch (error) {
		await releaseLoomOriginal(current.id, token);
		throw error;
	}
}

async function moveVideo(
	operationId: string,
	payload: ContentTransferPayload,
	item: ContentTransferVideoPlan,
	progress: ContentTransferProgress,
	current: NonNullable<Awaited<ReturnType<typeof getCurrentVideo>>>,
	media: MediaTransfer,
) {
	const organizationId = Organisation.OrganisationId.make(
		payload.organizationId,
	);
	const targetUserId = User.UserId.make(payload.targetUserId);
	const videoId = Video.VideoId.make(item.videoId);
	const destinationFolderId = Folder.FolderId.make(item.destinationFolderId);

	const ownerChanged = media.mode === "transfer";
	const claimToken = ownerChanged ? media.claimToken : undefined;
	const copied =
		item.sourceOwnerId !== payload.targetUserId
			? await copyAndVerifyObjects({
					payload,
					item,
					media,
				})
			: null;

	const placed = await db().transaction(async (tx) => {
		const accessRows = await tx
			.select({
				ownerId: Db.organizations.ownerId,
				memberUserId: Db.organizationMembers.userId,
				memberRole: Db.organizationMembers.role,
			})
			.from(Db.organizations)
			.leftJoin(
				Db.organizationMembers,
				and(
					eq(Db.organizationMembers.organizationId, Db.organizations.id),
					inArray(Db.organizationMembers.userId, [
						User.UserId.make(payload.requestedByUserId),
						targetUserId,
					]),
				),
			)
			.where(
				and(
					eq(Db.organizations.id, organizationId),
					isNull(Db.organizations.tombstoneAt),
				),
			)
			.for("share");
		const organization = accessRows[0];
		const actorMembership = accessRows.find(
			(row) => row.memberUserId === payload.requestedByUserId,
		);
		const targetMembership = accessRows.find(
			(row) => row.memberUserId === payload.targetUserId,
		);
		if (!organization) throw new FatalError("Organization no longer exists");
		if (
			organization.ownerId !== payload.requestedByUserId &&
			!canManageContentTransfer(actorMembership?.memberRole)
		) {
			throw new FatalError("The requesting user is no longer an administrator");
		}
		if (organization.ownerId !== payload.targetUserId && !targetMembership) {
			throw new FatalError("The destination user is no longer a member");
		}

		const [lockedVideo] = await tx
			.select({
				ownerId: Db.videos.ownerId,
				folderId: Db.videos.folderId,
				bucketId: Db.videos.bucket,
				storageIntegrationId: Db.videos.storageIntegrationId,
				uploadPhase: Db.videoUploads.phase,
				source: Db.videos.source,
				metadata: Db.videos.metadata,
				claimToken: sql<
					string | null
				>`JSON_UNQUOTE(JSON_EXTRACT(${Db.videos.metadata}, '$.loomReassignClaim.token'))`,
			})
			.from(Db.videos)
			.leftJoin(Db.videoUploads, eq(Db.videos.id, Db.videoUploads.videoId))
			.where(eq(Db.videos.id, videoId))
			.limit(1)
			.for("update");
		if (!lockedVideo) throw new FatalError(`Cap ${item.name} no longer exists`);
		if (
			lockedVideo.ownerId !== item.sourceOwnerId &&
			lockedVideo.ownerId !== payload.targetUserId
		) {
			throw new FatalError(`Ownership changed for ${item.name}`);
		}
		if (claimToken && lockedVideo.claimToken !== claimToken) {
			throw new RetryableError(
				`Loom original changed while copying ${item.name}`,
			);
		}
		if (media.mode === "cleanup") {
			const deferred = lockedVideo.metadata?.loomDeferredProcessing;
			if (
				lockedVideo.ownerId !== targetUserId ||
				deferred?.rawFileKey !== media.deferred.rawFileKey ||
				(deferred.status === "complete") !==
					(media.deferred.status === "complete")
			) {
				throw new RetryableError(
					`Loom media changed before cleanup for ${item.name}`,
				);
			}
		}
		if (
			lockedVideo.bucketId !== item.bucketId ||
			lockedVideo.storageIntegrationId !== item.storageIntegrationId ||
			(media.mode !== "cleanup" &&
				lockedVideo.uploadPhase !== item.sourceUploadPhase)
		) {
			throw new FatalError(`Storage changed for ${item.name}`);
		}
		if (!isDeepStrictEqual(lockedVideo.source, current.source)) {
			throw new RetryableError(`Media changed while copying ${item.name}`);
		}

		const sourceMembership =
			payload.source.type === "organization"
				? (
						await tx
							.select({
								id: Db.sharedVideos.id,
								folderId: Db.sharedVideos.folderId,
							})
							.from(Db.sharedVideos)
							.where(
								and(
									eq(Db.sharedVideos.id, item.sourceMembershipId),
									eq(Db.sharedVideos.videoId, videoId),
									eq(Db.sharedVideos.organizationId, organizationId),
								),
							)
							.limit(1)
							.for("update")
					)[0]
				: (
						await tx
							.select({
								id: Db.spaceVideos.id,
								folderId: Db.spaceVideos.folderId,
							})
							.from(Db.spaceVideos)
							.where(
								and(
									eq(Db.spaceVideos.id, item.sourceMembershipId),
									eq(Db.spaceVideos.videoId, videoId),
									eq(
										Db.spaceVideos.spaceId,
										Space.SpaceId.make(payload.source.spaceId),
									),
								),
							)
							.limit(1)
							.for("update")
					)[0];
		const reassignedWithoutShare =
			media.mode === "cleanup" && !sourceMembership;
		if (reassignedWithoutShare) {
			const [operation] = await tx
				.select({ result: Db.agentApiOperations.result })
				.from(Db.agentApiOperations)
				.where(runningTransfer(operationId))
				.limit(1)
				.for("update");
			if (!isContentTransferProgress(operation?.result)) {
				throw new FatalError("Content transfer is no longer running");
			}
			if (operation.result.currentVideoId === item.videoId) {
				return operation.result;
			}
			if (operation.result.processedVideos !== progress.processedVideos) {
				throw new FatalError("Content transfer has advanced past this video");
			}
		}
		if (!sourceMembership && lockedVideo.ownerId !== targetUserId) {
			throw new FatalError(`Source placement changed for ${item.name}`);
		}
		if (sourceMembership && sourceMembership.folderId !== item.sourceFolderId) {
			throw new FatalError(`Source placement changed for ${item.name}`);
		}

		const [currentFolder] =
			reassignedWithoutShare && lockedVideo.folderId
				? await tx
						.select({ id: Db.folders.id })
						.from(Db.folders)
						.where(
							and(
								eq(Db.folders.id, lockedVideo.folderId),
								recipientFolders(payload),
							),
						)
						.limit(1)
				: [];
		if (!currentFolder) {
			const path = reviewedDestinationPath(
				payload.folderPlan,
				destinationFolderId,
			);
			// Folder deletion locks the folder before updating its videos. Never wait for it while holding the video lock.
			const folders = await tx
				.select({
					id: Db.folders.id,
					name: Db.folders.name,
					parentId: Db.folders.parentId,
				})
				.from(Db.folders)
				.where(
					and(
						inArray(Db.folders.id, [...path.keys()]),
						recipientFolders(payload),
						eq(Db.folders.public, false),
					),
				)
				.for("share", { noWait: true });
			if (folders.length !== path.size)
				throw new FatalError(`Destination folder is missing for ${item.name}`);
			for (const folder of folders) {
				if (!matchesReviewedDestination(folder, path.get(folder.id))) {
					throw new FatalError("A destination folder changed after review");
				}
			}
		}

		const sourcePrefix = `${item.sourceOwnerId}/${item.videoId}/`;
		const destinationPrefix = `${payload.targetUserId}/${item.videoId}/`;
		const deferred =
			lockedVideo.ownerId !== targetUserId
				? lockedVideo.metadata?.loomDeferredProcessing
				: undefined;
		if (deferred && deferred.status !== "complete" && !claimToken) {
			throw new RetryableError(
				`Loom original changed while copying ${item.name}`,
			);
		}
		const original =
			deferred && deferred.status !== "complete"
				? getContentTransferLoomKeys(deferred.rawFileKey, item, targetUserId)
				: null;
		if (
			claimToken &&
			(!original || !copied?.objects.some(({ key }) => key === original.source))
		) {
			throw new RetryableError(`Loom original missing for ${item.name}`);
		}
		await tx
			.update(Db.videos)
			.set({
				ownerId: targetUserId,
				folderId: currentFolder?.id ?? destinationFolderId,
				...(original
					? {
							metadata: sql`JSON_SET(JSON_REMOVE(${Db.videos.metadata}, '$.loomReassignClaim'), '$.loomDeferredProcessing.rawFileKey', ${original.destination})`,
						}
					: {}),
				source: moveContentTransferSourceKeys(
					lockedVideo.source,
					sourcePrefix,
					destinationPrefix,
				),
				updatedAt: new Date(),
			})
			.where(eq(Db.videos.id, videoId));

		if (item.sourceOwnerId !== payload.targetUserId) {
			await tx
				.update(Db.videoUploads)
				.set({
					rawFileKey: sql`REPLACE(${Db.videoUploads.rawFileKey}, ${sourcePrefix}, ${destinationPrefix})`,
				})
				.where(
					and(
						eq(Db.videoUploads.videoId, videoId),
						like(Db.videoUploads.rawFileKey, `${sourcePrefix}%`),
					),
				);
			await tx
				.update(Db.videoEdits)
				.set({
					sourceKey: sql`REPLACE(${Db.videoEdits.sourceKey}, ${sourcePrefix}, ${destinationPrefix})`,
				})
				.where(
					and(
						eq(Db.videoEdits.videoId, videoId),
						like(Db.videoEdits.sourceKey, `${sourcePrefix}%`),
					),
				);
			await tx
				.update(Db.comments)
				.set({
					mediaKey: sql`REPLACE(${Db.comments.mediaKey}, ${sourcePrefix}, ${destinationPrefix})`,
					mediaMeta: sql`JSON_REPLACE(${Db.comments.mediaMeta}, '$.thumbnailKey', REPLACE(JSON_UNQUOTE(JSON_EXTRACT(${Db.comments.mediaMeta}, '$.thumbnailKey')), ${sourcePrefix}, ${destinationPrefix}))`,
				})
				.where(
					and(
						eq(Db.comments.videoId, videoId),
						like(Db.comments.mediaKey, `${sourcePrefix}%`),
					),
				);
		}

		if (sourceMembership) {
			if (payload.source.type === "organization") {
				await tx
					.delete(Db.sharedVideos)
					.where(eq(Db.sharedVideos.id, item.sourceMembershipId));
			} else {
				await tx
					.delete(Db.spaceVideos)
					.where(eq(Db.spaceVideos.id, item.sourceMembershipId));
			}
		}

		const nextProgress: ContentTransferProgress = {
			...progress,
			phase: "transferring",
			processedVideos: progress.processedVideos + 1,
			transferredVideos: progress.transferredVideos + (ownerChanged ? 1 : 0),
			alreadyOwnedVideos: progress.alreadyOwnedVideos + (ownerChanged ? 0 : 1),
			copiedObjects: progress.copiedObjects + (copied?.copiedObjects ?? 0),
			currentVideoId: item.videoId,
		};
		await setOperationProgress(operationId, nextProgress, tx);
		return nextProgress;
	});
	await enqueueVideoStorageNameSync(videoId);

	const cleanupWarnings = [...progress.cleanupWarnings];
	if (copied) {
		let incomplete = copied.skippedCleanup;
		try {
			for (let index = 0; index < copied.objects.length; index += 1_000) {
				await copied.bucket
					.deleteObjects(
						copied.objects.slice(index, index + 1_000).map((object) => ({
							Key: object.key,
						})),
					)
					.pipe(runWorkflowPromise);
			}
		} catch {
			incomplete = true;
		}
		if (incomplete) {
			cleanupWarnings.push(`Old media copies remain for ${item.name}`);
		}
	}

	if (isDeepStrictEqual(placed.cleanupWarnings, cleanupWarnings)) return placed;
	const nextProgress = { ...placed, cleanupWarnings };
	await db()
		.update(Db.agentApiOperations)
		.set({ result: nextProgress, updatedAt: new Date() })
		.where(
			and(
				runningTransfer(operationId),
				sql`JSON_UNQUOTE(JSON_EXTRACT(${Db.agentApiOperations.result}, '$.currentVideoId')) = ${item.videoId}`,
			),
		);
	return nextProgress;
}

async function cleanupSourceFolders(
	operationId: string,
	payload: ContentTransferPayload,
	progress: ContentTransferProgress,
) {
	"use step";

	const nextProgress: ContentTransferProgress = {
		...progress,
		phase: "cleaning_up",
		currentVideoId: null,
	};
	await setOperationProgress(operationId, nextProgress);

	const warning = await db().transaction(async (tx) => {
		const organizationId = Organisation.OrganisationId.make(
			payload.organizationId,
		);
		const sourceFolderIds = payload.sourceFolderIds.map((id) =>
			Folder.FolderId.make(id),
		);
		const sourceSpaceId =
			payload.source.type === "organization"
				? organizationId
				: Space.SpaceId.make(payload.source.spaceId);
		const lockedFolders = await tx
			.select({ id: Db.folders.id })
			.from(Db.folders)
			.where(
				and(
					inArray(Db.folders.id, sourceFolderIds),
					eq(Db.folders.organizationId, organizationId),
					eq(Db.folders.spaceId, sourceSpaceId),
				),
			)
			.for("update");
		if (lockedFolders.length !== payload.sourceFolderIds.length) {
			return "Source folders changed during the transfer";
		}

		const [organizationPlacement] = await tx
			.select({ id: Db.sharedVideos.id })
			.from(Db.sharedVideos)
			.where(inArray(Db.sharedVideos.folderId, sourceFolderIds))
			.limit(1);
		const [spacePlacement] = await tx
			.select({ id: Db.spaceVideos.id })
			.from(Db.spaceVideos)
			.where(inArray(Db.spaceVideos.folderId, sourceFolderIds))
			.limit(1);
		const [personalPlacement] = await tx
			.select({ id: Db.videos.id })
			.from(Db.videos)
			.where(inArray(Db.videos.folderId, sourceFolderIds))
			.limit(1);
		const [newChild] = await tx
			.select({ id: Db.folders.id })
			.from(Db.folders)
			.where(
				and(
					inArray(Db.folders.parentId, sourceFolderIds),
					notInArray(Db.folders.id, sourceFolderIds),
				),
			)
			.limit(1);
		if (
			organizationPlacement ||
			spacePlacement ||
			personalPlacement ||
			newChild
		) {
			return "Source folders were kept because they received new content";
		}

		await tx
			.delete(Db.folders)
			.where(
				and(
					inArray(Db.folders.id, sourceFolderIds),
					eq(Db.folders.organizationId, organizationId),
					eq(Db.folders.spaceId, sourceSpaceId),
				),
			);
		return null;
	});

	const completed: ContentTransferProgress = {
		...nextProgress,
		removedSourceFolder: warning === null,
		cleanupWarnings: warning
			? [...nextProgress.cleanupWarnings, warning]
			: nextProgress.cleanupWarnings,
	};
	await setOperationProgress(operationId, completed);
	return completed;
}

async function completeOperation(
	operationId: string,
	progress: ContentTransferProgress,
) {
	"use step";

	const now = new Date();
	await db()
		.update(Db.agentApiOperations)
		.set({
			state: "succeeded",
			result: { ...progress, currentVideoId: null },
			completedAt: now,
			updatedAt: now,
			errorCode: null,
			errorMessage: null,
		})
		.where(eq(Db.agentApiOperations.id, operationId));
}

async function failOperation(operationId: string, error: unknown) {
	"use step";

	const now = new Date();
	await db()
		.update(Db.agentApiOperations)
		.set({
			state: "failed",
			errorCode: "CONTENT_TRANSFER_FAILED",
			errorMessage:
				error instanceof Error ? error.message : "Content transfer failed",
			completedAt: now,
			updatedAt: now,
		})
		.where(eq(Db.agentApiOperations.id, operationId));
}

export async function transferOrganizationContentWorkflow(input: {
	operationId: string;
}) {
	"use workflow";

	try {
		const payload = await claimOperation(input.operationId);
		if (!payload) return;
		let progress = initialProgress(payload);
		await verifySourceSnapshot(payload);
		progress = await createDestinationFolders(
			input.operationId,
			payload,
			progress,
		);
		for (const item of payload.videoPlan) {
			progress = await transferOneVideo(
				input.operationId,
				payload,
				item,
				progress,
			);
		}
		progress = await cleanupSourceFolders(input.operationId, payload, progress);
		await completeOperation(input.operationId, progress);
	} catch (error) {
		await failOperation(input.operationId, error);
		throw error;
	}
}
