import { decrypt } from "@cap/database/crypto";

export const MOBILE_VIDEO_ACCESS_HEADER = "x-cap-video-access";
const MOBILE_VIDEO_ACCESS_MAX_TOKEN_LENGTH = 4096;

export type MobileVideoAccessToken = {
	videoId: string;
	userId: string;
	hashes: string[];
	expiresAt: number;
};

export async function readMobileVideoAccessHashes(
	token: string | undefined,
	videoId: string,
	userId: string,
): Promise<string[]> {
	if (
		typeof token !== "string" ||
		token.length === 0 ||
		token.length > MOBILE_VIDEO_ACCESS_MAX_TOKEN_LENGTH
	) {
		return [];
	}
	try {
		const parsed = JSON.parse(
			await decrypt(token),
		) as Partial<MobileVideoAccessToken>;
		if (
			parsed.videoId !== videoId ||
			parsed.userId !== userId ||
			typeof parsed.expiresAt !== "number" ||
			parsed.expiresAt < Date.now() ||
			!Array.isArray(parsed.hashes)
		) {
			return [];
		}
		return parsed.hashes
			.filter((hash): hash is string => typeof hash === "string")
			.slice(0, 10);
	} catch {
		return [];
	}
}
