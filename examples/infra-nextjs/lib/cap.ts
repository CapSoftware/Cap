import "server-only";

export type Video = {
	id: string;
	name: string;
	status: "uploading" | "processing" | "ready" | "errored";
	errorReason: string | null;
	width: number | null;
	height: number | null;
	shareUrl: string;
	embedUrl: string;
	posterUrl: string | null;
	captions?: { language: string; url: string }[];
};

export type Upload = {
	videoId: string;
	token: string;
	uploadUrl: string;
	embedUrl: string;
};

export type Transcript = {
	id: string;
	status: "uploading" | "queued" | "processing" | "complete" | "error";
	videoId: string | null;
	wordCount: number | null;
	error: { code: string; message: string } | null;
};

export class CapApiError extends Error {
	constructor(
		readonly status: number,
		readonly code: string,
		message: string,
	) {
		super(message);
	}
}

const apiUrl = () =>
	`${(process.env.CAP_API_URL ?? "https://cap.so").replace(/\/+$/, "")}/api/developer/v1`;

export async function cap<T>(
	method: "GET" | "POST" | "DELETE",
	path: string,
	options: { body?: unknown; headers?: Record<string, string> } = {},
): Promise<T> {
	const key = process.env.CAP_SECRET_KEY;
	if (!key) {
		throw new CapApiError(
			500,
			"missing_secret_key",
			"Set CAP_SECRET_KEY to your Cap Infra secret key.",
		);
	}
	for (let attempt = 1; ; attempt++) {
		const response = await fetch(`${apiUrl()}${path}`, {
			method,
			headers: {
				Authorization: `Bearer ${key}`,
				...(options.body === undefined
					? {}
					: { "Content-Type": "application/json" }),
				...options.headers,
			},
			body:
				options.body === undefined ? undefined : JSON.stringify(options.body),
			cache: "no-store",
		});
		if (response.status === 429 && attempt < 3) {
			const seconds = Number(response.headers.get("Retry-After")) || 5;
			await new Promise((resolve) => setTimeout(resolve, seconds * 1000));
			continue;
		}
		const json = await response.json().catch(() => ({}));
		if (!response.ok) {
			throw new CapApiError(
				response.status,
				json.code ?? `http_${response.status}`,
				json.message ?? `Cap answered ${response.status}`,
			);
		}
		return json.data as T;
	}
}

export function createUpload(name: string, corsOrigin: string) {
	return cap<Upload>("POST", "/uploads", {
		body: { name, corsOrigin, maxBytes: 2 * 1024 ** 3 },
	});
}

export function renewUploadToken(videoId: string, corsOrigin: string) {
	return cap<{ token: string }>(
		"POST",
		`/uploads/${encodeURIComponent(videoId)}/token`,
		{ body: { corsOrigin, maxBytes: 2 * 1024 ** 3 } },
	);
}

export function getVideo(videoId: string) {
	return cap<Video>("GET", `/videos/${encodeURIComponent(videoId)}`);
}

export function startCaptions(videoId: string) {
	return cap<Transcript>("POST", "/transcripts", {
		body: { videoId },
		headers: { "Idempotency-Key": `captions-${videoId}` },
	});
}

export function getTranscript(transcriptId: string) {
	return cap<Transcript>(
		"GET",
		`/transcripts/${encodeURIComponent(transcriptId)}`,
	);
}

export function errorResponse(error: unknown) {
	if (error instanceof CapApiError) {
		return Response.json(
			{ error: error.code, message: error.message },
			{ status: error.status },
		);
	}
	return Response.json({ error: "upstream_failed" }, { status: 502 });
}
