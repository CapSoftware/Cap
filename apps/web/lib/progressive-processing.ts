import { createHash } from "node:crypto";
import { serverEnv } from "@cap/env";

export const PROGRESSIVE_PREFETCH_PARTS = 400;
export const PROGRESSIVE_PREFETCH_URL_EXPIRES_SECONDS = 12 * 60 * 60;
const PREFETCH_START_TIMEOUT_MS = 5_000;

export type ProgressiveArm = "prefetch" | "control";

function progressivePercent(): number {
	const value = Number(serverEnv().CAP_PROGRESSIVE_PROCESSING_PERCENT ?? "0");
	return Number.isFinite(value) ? Math.min(100, Math.max(0, value)) : 0;
}

// Each recording lands in the same arm every time it is asked about, so the
// upload and its processing job agree without storing anything.
export function progressiveArm(
	videoId: string,
	percent = progressivePercent(),
): ProgressiveArm | null {
	if (percent <= 0) return null;
	const slot =
		createHash("sha256").update(videoId).digest().readUInt16BE(0) % 100;
	return slot < percent ? "prefetch" : "control";
}

// Keyed by upload, so a prefetch still following an abandoned upload of the
// same recording cannot touch the files of the upload that completed.
export function progressivePrefetchToken(uploadId: string) {
	return createHash("sha256").update(uploadId).digest("hex").slice(0, 24);
}

export function progressivePrefetchKeys(
	ownerId: string,
	videoId: string,
	token: string,
) {
	const base = `${ownerId}/${videoId}/prefetch/${token}`;
	return {
		manifest: `${base}/manifest.json`,
		output: `${base}/output.mp4`,
		cancel: `${base}/cancel`,
	};
}

const PREFETCH_HEARTBEAT_STALE_MS = 20_000;

// A prefetch writes its manifest last, so once the manifest is final or its
// heartbeat has stopped, nothing more of the prefetch will be written.
export function isPrefetchSettled(
	manifest: string | null,
	now = Date.now(),
): boolean {
	if (!manifest) return true;
	try {
		const parsed = JSON.parse(manifest) as {
			state?: unknown;
			heartbeatAt?: unknown;
		};
		return (
			parsed.state !== "running" ||
			typeof parsed.heartbeatAt !== "number" ||
			now - parsed.heartbeatAt >= PREFETCH_HEARTBEAT_STALE_MS
		);
	} catch {
		return true;
	}
}

// Unlike a missing or stale manifest, a final one proves the prefetch has
// stopped writing.
export function isPrefetchFinal(manifest: string | null): boolean {
	if (!manifest) return false;
	try {
		const { state } = JSON.parse(manifest) as { state?: unknown };
		return state === "ready" || state === "failed";
	} catch {
		return false;
	}
}

export async function requestProgressivePrefetch(body: {
	videoId: string;
	userId: string;
	inputExtension: string;
	partUrls: string[];
	outputPresignedUrl: string;
	manifestPresignedUrl: string;
	cancelPresignedUrl: string;
	maxOutputSeconds?: number;
}): Promise<boolean> {
	const mediaServerUrl = serverEnv().MEDIA_SERVER_URL;
	if (!mediaServerUrl) return false;
	const secret = serverEnv().MEDIA_SERVER_WEBHOOK_SECRET;
	try {
		const response = await fetch(`${mediaServerUrl}/video/prefetch`, {
			method: "POST",
			headers: {
				"Content-Type": "application/json",
				...(secret ? { "x-media-server-secret": secret } : {}),
			},
			body: JSON.stringify(body),
			signal: AbortSignal.timeout(PREFETCH_START_TIMEOUT_MS),
		});
		return response.status === 202;
	} catch {
		return false;
	}
}
