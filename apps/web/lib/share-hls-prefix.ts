import { createHash } from "node:crypto";

/**
 * The storage prefix of a share-page HLS ladder. It is derived from the exact
 * progressive MP4 the ladder was encoded from (its key and ETag), so a ladder's
 * files never change once written and a replaced MP4 gets a new prefix.
 */
export function shareHlsPrefix(
	ownerId: string,
	videoId: string,
	sourceKey: string,
	sourceIdentity: string,
): string {
	const fingerprint = createHash("sha256")
		.update(`${sourceKey}\n${sourceIdentity}`)
		.digest("hex")
		.slice(0, 24);
	return `${ownerId}/${videoId}/.recording/outputs/share-hls/${fingerprint}/`;
}
