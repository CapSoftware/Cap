import { videos } from "@cap/database/schema";
import { sql } from "drizzle-orm";

export function matchesAdminReplacement(id: string | undefined) {
	return sql`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.adminReplacementId')) <=> ${id ?? null}`;
}

export function pendingReplacementTranscription() {
	return sql<boolean>`JSON_EXTRACT(${videos.metadata}, '$.replacementTranscriptionPending') = true`;
}

export function releaseTranscriptionClaim(
	adminReplacementId: string | null | undefined,
) {
	return {
		transcriptionStatus: null,
		...(adminReplacementId
			? {
					metadata: sql`JSON_SET(JSON_REMOVE(${videos.metadata}, '$.transcriptionQueuedAt'), '$.replacementTranscriptionPending', CAST('true' AS JSON))`,
				}
			: {}),
	};
}
