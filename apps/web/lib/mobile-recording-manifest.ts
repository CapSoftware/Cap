import { createHash } from "node:crypto";
import { videos } from "@cap/database/schema";
import type { DbClient } from "@cap/web-backend";
import type { User, Video } from "@cap/web-domain";
import { and, eq } from "drizzle-orm";

export async function claimMobileManifest(
	db: DbClient,
	videoId: Video.VideoId,
	ownerId: User.UserId,
	manifest: string,
	existing: string | undefined,
) {
	if (existing !== undefined && existing !== manifest) return "conflict";

	// The playlist can serve the manifest before the first processing job exists.
	// Reserve its contents across concurrent completions without holding a lock during upload.
	const digest = createHash("sha256").update(manifest).digest("hex");
	const owned = and(eq(videos.id, videoId), eq(videos.ownerId, ownerId));
	return db.transaction(async (tx) => {
		const [row] = await tx
			.select({ source: videos.source })
			.from(videos)
			.where(owned)
			.for("update");
		if (row?.source.type === "desktopMP4") return "published";
		if (row?.source.type !== "desktopSegments") return "conflict";
		const claimed = row.source.mobileManifestSha256;
		if (claimed && claimed !== digest) return "conflict";
		if (!claimed) {
			await tx
				.update(videos)
				.set({ source: { ...row.source, mobileManifestSha256: digest } })
				.where(owned);
		}
		return existing === undefined ? "write" : "existing";
	});
}
