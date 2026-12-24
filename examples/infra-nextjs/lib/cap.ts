import "server-only";

const CAP_ORIGIN = process.env.CAP_API_ORIGIN ?? "https://cap.so";

export type VideoStatus = "uploading" | "processing" | "ready" | "errored";

export type CapVideo = {
	id: string;
	name: string;
	externalUserId: string | null;
	status: VideoStatus;
	errorReason: string | null;
	durationSeconds: number | null;
	width: number | null;
	height: number | null;
	hlsUrl: string | null;
	mp4Url: string | null;
	posterUrl: string | null;
	shareUrl: string;
	embedUrl: string;
	createdAt: string;
	test: boolean;
};

export type CapVideoStatus = Pick<
	CapVideo,
	| "id"
	| "status"
	| "errorReason"
	| "width"
	| "height"
	| "hlsUrl"
	| "mp4Url"
	| "posterUrl"
> & {
	outputs: Record<"hls" | "mp4", "ready" | "processing" | "failed" | "none">;
};

export type CapUpload = {
	videoId: string;
	token: string;
	uploadUrl: string;
	expiresAt: string;
	shareUrl: string;
	embedUrl: string;
};

export class CapApiError extends Error {
	constructor(
		readonly status: number,
		readonly code: string,
		readonly retryAfter: string | null,
	) {
		super(`Cap API answered ${status} ${code}`);
	}
}

export async function capApi<T>(
	method: "GET" | "POST" | "DELETE",
	path: string,
	body?: unknown,
): Promise<T> {
	const secretKey = process.env.CAP_SECRET_KEY;
	if (!secretKey) throw new Error("CAP_SECRET_KEY is not set");
	const headers: Record<string, string> = {
		Authorization: `Bearer ${secretKey}`,
	};
	if (body !== undefined) headers["Content-Type"] = "application/json";
	const response = await fetch(`${CAP_ORIGIN}/api/developer/v1${path}`, {
		method,
		headers,
		body: body === undefined ? undefined : JSON.stringify(body),
		cache: "no-store",
	});
	const json = (await response.json().catch(() => null)) as {
		data?: T;
		code?: string;
	} | null;
	if (!response.ok || !json) {
		throw new CapApiError(
			response.status,
			json?.code ?? "request_failed",
			response.headers.get("Retry-After"),
		);
	}
	return json.data as T;
}

export const videoPath = (videoId: string, userId: string, suffix = "") =>
	`/videos/${encodeURIComponent(videoId)}${suffix}?userId=${encodeURIComponent(userId)}`;

export function errorResponse(error: unknown) {
	if (error instanceof CapApiError) {
		const headers = new Headers();
		if (error.retryAfter) headers.set("Retry-After", error.retryAfter);
		const keyRefused = error.status === 401 || error.status === 403;
		if (keyRefused || error.status >= 500) console.error(error.message);
		return Response.json(
			{ error: error.code },
			{ status: keyRefused ? 502 : error.status, headers },
		);
	}
	console.error(error);
	return Response.json({ error: "upstream_failed" }, { status: 502 });
}
