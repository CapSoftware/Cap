import { videos } from "@cap/database/schema";
import { sql } from "drizzle-orm";

export function matchesAdminReplacement(id: string | undefined) {
	return sql`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.adminReplacementId')) <=> ${id ?? null}`;
}

export function pendingReplacementTranscription() {
	return sql<boolean>`JSON_EXTRACT(${videos.metadata}, '$.replacementTranscriptionPending') = true`;
}
