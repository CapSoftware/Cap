"use server";

import { db } from "@cap/database";
import { getCurrentUser } from "@cap/database/auth/session";
import {
	importedVideos,
	organizationMembers,
	organizations,
	s3Buckets,
	sharedVideos,
	spaces,
	spaceVideos,
	storageIntegrations,
	videos,
	videoUploads,
} from "@cap/database/schema";
import type { Organisation, User, Video } from "@cap/web-domain";
import { and, asc, eq, inArray, isNull, notExists, or } from "drizzle-orm";
import { revalidatePath } from "next/cache";
import {
	CAP_ORGANIZATION_MOVE_UPLOADING_REASON,
	getCapOrganizationMoveBlockReason,
} from "@/lib/cap-organization-move";
import { freePlanFitInOrganization } from "@/lib/free-plan-measure";
import { getEffectiveOrganizationRole } from "@/lib/permissions/roles";

export type CapOrganizationMoveDestination = {
	id: Organisation.OrganisationId;
	name: string;
	blockedReason: string | null;
};

export type CapOrganizationMoveOptions = {
	currentOrganizationId: Organisation.OrganisationId;
	currentOrganizationName: string | null;
	blockedReason: string | null;
	destinations: CapOrganizationMoveDestination[];
};

export type MoveCapToOrganizationResult =
	| { success: true; organizationName: string }
	| { success: false; error: string };

type OwnedCap = NonNullable<Awaited<ReturnType<typeof getOwnedCap>>>;

const hasActiveUpload = (cap: OwnedCap) =>
	cap.uploadVideoId !== null && !cap.isScreenshot;

function affectedRows(result: unknown) {
	const header = Array.isArray(result) ? result[0] : result;
	return (header as { affectedRows?: number } | undefined)?.affectedRows ?? 0;
}

async function getOwnedCap(userId: User.UserId, videoId: Video.VideoId) {
	const [cap] = await db()
		.select({
			id: videos.id,
			ownerId: videos.ownerId,
			orgId: videos.orgId,
			createdAt: videos.createdAt,
			metadata: videos.metadata,
			duration: videos.duration,
			isScreenshot: videos.isScreenshot,
			bucketId: videos.bucket,
			bucketOwnerId: s3Buckets.ownerId,
			bucketOrganizationId: s3Buckets.organizationId,
			storageIntegrationId: videos.storageIntegrationId,
			storageIntegrationOwnerId: storageIntegrations.ownerId,
			storageIntegrationOrganizationId: storageIntegrations.organizationId,
			uploadVideoId: videoUploads.videoId,
		})
		.from(videos)
		.leftJoin(s3Buckets, eq(s3Buckets.id, videos.bucket))
		.leftJoin(
			storageIntegrations,
			eq(storageIntegrations.id, videos.storageIntegrationId),
		)
		.leftJoin(videoUploads, eq(videoUploads.videoId, videos.id))
		.where(and(eq(videos.id, videoId), eq(videos.ownerId, userId)))
		.limit(1);

	return cap ?? null;
}

async function getAccessibleOrganizations(userId: User.UserId) {
	const rows = await db()
		.select({
			id: organizations.id,
			name: organizations.name,
			ownerId: organizations.ownerId,
			memberRole: organizationMembers.role,
		})
		.from(organizations)
		.leftJoin(
			organizationMembers,
			and(
				eq(organizationMembers.organizationId, organizations.id),
				eq(organizationMembers.userId, userId),
			),
		)
		.where(
			and(
				isNull(organizations.tombstoneAt),
				or(
					eq(organizations.ownerId, userId),
					eq(organizationMembers.userId, userId),
				),
			),
		)
		.orderBy(asc(organizations.name));

	const accessible = new Map<
		Organisation.OrganisationId,
		{ id: Organisation.OrganisationId; name: string }
	>();
	for (const row of rows) {
		const role = getEffectiveOrganizationRole({
			userId,
			ownerId: row.ownerId,
			memberRole: row.memberRole,
		});
		if (role && !accessible.has(row.id)) {
			accessible.set(row.id, { id: row.id, name: row.name });
		}
	}
	return [...accessible.values()];
}

async function getMoveBlockReason(
	cap: OwnedCap,
	target: { id: Organisation.OrganisationId; name: string },
) {
	const reason = getCapOrganizationMoveBlockReason({
		sourceOrganizationId: cap.orgId,
		targetOrganizationId: target.id,
		hasActiveUpload: hasActiveUpload(cap),
		storage: cap,
	});
	if (reason) return reason;

	const fit = await freePlanFitInOrganization({
		id: cap.id,
		ownerId: cap.ownerId,
		orgId: target.id,
		createdAt: cap.createdAt,
		metadata: cap.metadata,
		duration: cap.duration,
		isScreenshot: cap.isScreenshot,
	});
	if (fit === "over")
		return `This Cap is longer than the free plan allows, and ${target.name} isn't on Cap Pro`;
	if (fit === "unknown")
		return `This Cap's length isn't known, and ${target.name} isn't on Cap Pro`;
	return null;
}

export async function getCapOrganizationMoveOptions(
	videoId: Video.VideoId,
): Promise<CapOrganizationMoveOptions | null> {
	const user = await getCurrentUser();
	if (!user || typeof videoId !== "string") return null;

	const [cap, accessible] = await Promise.all([
		getOwnedCap(user.id, videoId),
		getAccessibleOrganizations(user.id),
	]);
	if (!cap) return null;

	const blockedReason = hasActiveUpload(cap)
		? CAP_ORGANIZATION_MOVE_UPLOADING_REASON
		: null;
	const destinations = await Promise.all(
		accessible
			.filter((organization) => organization.id !== cap.orgId)
			.map(async (organization) => ({
				...organization,
				blockedReason: blockedReason
					? null
					: await getMoveBlockReason(cap, organization),
			})),
	);

	return {
		currentOrganizationId: cap.orgId,
		currentOrganizationName:
			accessible.find((organization) => organization.id === cap.orgId)?.name ??
			null,
		blockedReason,
		destinations,
	};
}

export async function moveCapToOrganization({
	videoId,
	organizationId,
}: {
	videoId: Video.VideoId;
	organizationId: Organisation.OrganisationId;
}): Promise<MoveCapToOrganizationResult> {
	const user = await getCurrentUser();
	if (!user) return { success: false, error: "Sign in to move this Cap" };
	if (typeof videoId !== "string" || typeof organizationId !== "string") {
		return { success: false, error: "Choose a Cap and an organization" };
	}

	const [cap, accessible] = await Promise.all([
		getOwnedCap(user.id, videoId),
		getAccessibleOrganizations(user.id),
	]);
	if (!cap) return { success: false, error: "Cap not found" };

	const target = accessible.find(
		(organization) => organization.id === organizationId,
	);
	if (!target) {
		return {
			success: false,
			error: "You aren't a member of that organization",
		};
	}

	const blockedReason = await getMoveBlockReason(cap, target);
	if (blockedReason) return { success: false, error: blockedReason };

	const sourceOrganizationId = cap.orgId;
	const moved = await db().transaction(async (tx) => {
		const updated = await tx
			.update(videos)
			.set({ orgId: target.id, folderId: null })
			.where(
				and(
					eq(videos.id, cap.id),
					eq(videos.ownerId, user.id),
					eq(videos.orgId, sourceOrganizationId),
					cap.isScreenshot
						? undefined
						: notExists(
								tx
									.select({ videoId: videoUploads.videoId })
									.from(videoUploads)
									.where(eq(videoUploads.videoId, cap.id)),
							),
				),
			);
		if (affectedRows(updated) === 0) return false;

		await tx
			.delete(sharedVideos)
			.where(
				and(
					eq(sharedVideos.videoId, cap.id),
					eq(sharedVideos.organizationId, sourceOrganizationId),
				),
			);
		await tx
			.delete(spaceVideos)
			.where(
				and(
					eq(spaceVideos.videoId, cap.id),
					inArray(
						spaceVideos.spaceId,
						tx
							.select({ id: spaces.id })
							.from(spaces)
							.where(eq(spaces.organizationId, sourceOrganizationId)),
					),
				),
			);

		const imports = await tx
			.select({
				source: importedVideos.source,
				sourceId: importedVideos.sourceId,
			})
			.from(importedVideos)
			.where(
				and(
					eq(importedVideos.id, cap.id),
					eq(importedVideos.orgId, sourceOrganizationId),
				),
			);
		for (const imported of imports) {
			const sourceImport = and(
				eq(importedVideos.orgId, sourceOrganizationId),
				eq(importedVideos.source, imported.source),
				eq(importedVideos.sourceId, imported.sourceId),
			);
			const [alreadyInTarget] = await tx
				.select({ id: importedVideos.id })
				.from(importedVideos)
				.where(
					and(
						eq(importedVideos.orgId, target.id),
						eq(importedVideos.source, imported.source),
						eq(importedVideos.sourceId, imported.sourceId),
					),
				)
				.limit(1);
			if (alreadyInTarget) {
				await tx.delete(importedVideos).where(sourceImport);
			} else {
				await tx
					.update(importedVideos)
					.set({ orgId: target.id })
					.where(sourceImport);
			}
		}

		return true;
	});

	if (!moved) {
		return {
			success: false,
			error: "This Cap changed while it was being moved. Try again.",
		};
	}

	revalidatePath("/dashboard/caps");
	revalidatePath("/dashboard/shared-caps");
	revalidatePath("/dashboard/folder/[id]", "page");
	revalidatePath("/dashboard/spaces/[spaceId]", "page");
	revalidatePath("/dashboard/spaces/[spaceId]/folder/[folderId]", "page");
	revalidatePath(`/s/${cap.id}`);

	return { success: true, organizationName: target.name };
}
