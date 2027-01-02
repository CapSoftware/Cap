import { randomUUID } from "node:crypto";
import { db } from "@cap/database";
import { videos } from "@cap/database/schema";
import type { VideoMetadata } from "@cap/database/types";
import type { User, Video } from "@cap/web-domain";
import { and, eq, or, sql } from "drizzle-orm";
import { LOOM_REASSIGN_CLAIM_TTL_MS } from "@/lib/loom-original-key";

export async function claimLoomOriginal(
	id: Video.VideoId,
	ownerId: User.UserId,
	transfer?: {
		operationId: string;
		deferred: NonNullable<VideoMetadata["loomDeferredProcessing"]>;
	},
) {
	const token = randomUUID();
	const claimedAt = new Date();
	const [result] = await db()
		.update(videos)
		.set({
			metadata: sql`JSON_SET(COALESCE(${videos.metadata}, JSON_OBJECT()), '$.loomReassignClaim', JSON_OBJECT('token', ${token}, 'at', ${claimedAt.toISOString()}, 'operationId', ${transfer?.operationId ?? null}))`,
		})
		.where(
			and(
				eq(videos.id, id),
				eq(videos.ownerId, ownerId),
				transfer &&
					sql`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.loomDeferredProcessing.status')) = ${transfer.deferred.status}`,
				transfer &&
					sql`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.loomDeferredProcessing.startedAt')) <=> ${transfer.deferred.startedAt ?? null}`,
				or(
					sql`JSON_EXTRACT(${videos.metadata}, '$.loomReassignClaim') IS NULL`,
					sql`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.loomReassignClaim.at')) < ${new Date(claimedAt.getTime() - LOOM_REASSIGN_CLAIM_TTL_MS).toISOString()}`,
					transfer &&
						sql`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.loomReassignClaim.operationId')) = ${transfer.operationId}`,
				),
			),
		);
	return result.affectedRows === 1 ? token : null;
}

function matchingClaim(id: Video.VideoId, token: string) {
	return and(
		eq(videos.id, id),
		sql`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.loomReassignClaim.token')) = ${token}`,
	);
}

export async function withLoomOriginalClaim<T>(
	id: Video.VideoId,
	ownerId: User.UserId,
	token: string,
	copy: () => Promise<T>,
) {
	return db().transaction(async (tx) => {
		const [claim] = await tx
			.select({ id: videos.id })
			.from(videos)
			.where(and(matchingClaim(id, token), eq(videos.ownerId, ownerId)))
			.for("share");
		if (!claim) return null;
		return copy();
	});
}

export async function releaseLoomOriginal(id: Video.VideoId, token: string) {
	await db()
		.update(videos)
		.set({
			metadata: sql`JSON_REMOVE(${videos.metadata}, '$.loomReassignClaim')`,
		})
		.where(matchingClaim(id, token));
}
