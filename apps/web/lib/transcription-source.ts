import { videos } from "@cap/database/schema";
import { sql } from "drizzle-orm";

export function matchesAdminReplacement(id: string | undefined) {
	return sql`JSON_UNQUOTE(JSON_EXTRACT(${videos.metadata}, '$.adminReplacementId')) <=> ${id ?? null}`;
}

export function canUseSegments(video: typeof videos.$inferSelect) {
	if (video.source.type === "desktopSegments") return true;
	if (video.source.type !== "desktopMP4") return false;
	// The legacy mux also writes a receipt. An admin replacement uses the
	// same canonical path, but removes the receipt.
	const receipt = video.metadata?.desktopRecordingUpload;
	return (
		receipt?.artifact.kind === "segments" &&
		receipt.outputKey === video.source.outputKey
	);
}

export function matchesTranscriptionSource(
	current: typeof videos.$inferSelect,
	video: typeof videos.$inferSelect,
) {
	if (
		current.ownerId !== video.ownerId ||
		current.bucket !== video.bucket ||
		current.storageIntegrationId !== video.storageIntegrationId ||
		current.metadata?.adminReplacementId !==
			video.metadata?.adminReplacementId ||
		current.metadata?.editProcessing?.resultCommitted
	)
		return false;
	if (video.source.type === "desktopSegments") return canUseSegments(current);
	const key =
		"outputKey" in current.source ? current.source.outputKey : undefined;
	return (
		current.source.type === video.source.type &&
		key === ("outputKey" in video.source ? video.source.outputKey : undefined)
	);
}
