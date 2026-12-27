import { randomUUID } from "node:crypto";
import { db } from "@cap/database";
import { videos } from "@cap/database/schema";
import type { User, Video } from "@cap/web-domain";
import { and, eq, type SQL, sql } from "drizzle-orm";
import { LOOM_REASSIGN_CLAIM_TTL_MS } from "@/lib/loom-original-key";

export async function claimLoomOriginal(
	id: Video.VideoId,
	ownerId: User.UserId,
	expected?: SQL,
) {
	const token = randomUUID();
	const claimedAt = new Date();
	const [result] = await db()
		.update(videos)
		.set({
			metadata: sql`JSON_SET(COALESCE(${videos.metadata}, JSON_OBJECT()), '$.loomReassignClaim', JSON_OBJECT('token', ${token}, 'at', ${claimedAt.toISOString()}))`,
		})
		.where(
			and(
				eq(videos.id, id),
				eq(videos.ownerId, ownerId),
				expected,
				sql`(JSON_EXTRACT(${videos.metadata}, '$.loomReassignClaim') IS NULL OR JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.loomReassignClaim.at')) < ${new Date(claimedAt.getTime() - LOOM_REASSIGN_CLAIM_TTL_MS).toISOString()})`,
			),
		);
	return result.affectedRows === 1 ? token : null;
}

export async function releaseLoomOriginal(id: Video.VideoId, token: string) {
	await db()
		.update(videos)
		.set({
			metadata: sql`JSON_REMOVE(${videos.metadata}, '$.loomReassignClaim')`,
		})
		.where(
			and(
				eq(videos.id, id),
				sql`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.loomReassignClaim.token')) = ${token}`,
			),
		);
}
