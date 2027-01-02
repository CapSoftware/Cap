import { randomUUID } from "node:crypto";
import { type NextRequest, NextResponse } from "next/server";
import {
	isLoomDownloadRateLimited,
	LOOM_DOWNLOAD_RATE_LIMITED_MESSAGE,
} from "@/lib/loom-download-rate-limit";
import {
	fetchConvertedVideoViaMediaServer,
	isMediaServerConfigured,
} from "@/lib/media-client";
import { convertRemoteVideoToMp4Buffer } from "@/lib/video-convert";

function isHlsUrl(url: string): boolean {
	return (url.split("?")[0] ?? "").toLowerCase().endsWith(".m3u8");
}

function isMpdUrl(url: string): boolean {
	return (url.split("?")[0] ?? "").toLowerCase().endsWith(".mpd");
}

function isStreamingUrl(url: string): boolean {
	return isHlsUrl(url) || isMpdUrl(url);
}

function getInputExtension(url: string): string | undefined {
	const pathname = new URL(url).pathname.toLowerCase();

	if (pathname.endsWith(".m3u8")) {
		return ".m3u8";
	}

	if (pathname.endsWith(".mpd")) {
		return ".mpd";
	}

	if (pathname.endsWith(".mp4")) {
		return ".mp4";
	}

	return undefined;
}

async function fetchLoomCdnUrl(
	videoId: string,
	endpoint: string,
	body: Record<string, unknown> | null,
): Promise<string | null> {
	try {
		const options: RequestInit = { method: "POST" };
		if (body) {
			options.headers = {
				"Content-Type": "application/json",
				Accept: "application/json",
			};
			options.body = JSON.stringify(body);
		}

		const response = await fetch(
			`https://www.loom.com/api/campaigns/sessions/${videoId}/${endpoint}`,
			options,
		);

		if (!response.ok || response.status === 204) return null;

		const text = await response.text();
		if (!text.trim()) return null;

		const data = JSON.parse(text) as { url?: string };
		return data.url ?? null;
	} catch {
		return null;
	}
}

async function tryGetDirectMp4Url(videoId: string): Promise<string | null> {
	const requestVariants: Array<{
		endpoint: string;
		body: Record<string, unknown> | null;
	}> = [
		{
			endpoint: "transcoded-url",
			body: {
				anonID: randomUUID(),
				deviceID: null,
				force_original: false,
				password: null,
			},
		},
		{
			endpoint: "raw-url",
			body: {
				anonID: randomUUID(),
				deviceID: null,
				force_original: false,
				password: null,
			},
		},
		{ endpoint: "transcoded-url", body: null },
		{ endpoint: "raw-url", body: null },
	];

	let fallbackStreamingUrl: string | null = null;

	for (const { endpoint, body } of requestVariants) {
		const url = await fetchLoomCdnUrl(videoId, endpoint, body);
		if (!url) continue;

		if (!isStreamingUrl(url)) return url;

		if (!fallbackStreamingUrl) fallbackStreamingUrl = url;
	}

	return fallbackStreamingUrl;
}

function createMp4StreamResponse(
	response: Response,
	filename: string,
	headOnly = false,
): NextResponse {
	const headers: Record<string, string> = {
		"Content-Type": "video/mp4",
		"Content-Disposition": `attachment; filename="${filename}"`,
		"Cache-Control": "no-store",
	};
	const contentLength = response.headers.get("content-length");
	if (
		contentLength &&
		/^\d+$/.test(contentLength) &&
		!response.headers.get("content-encoding")
	) {
		headers["Content-Length"] = contentLength;
	}
	if (headOnly) {
		void response.body?.cancel().catch(() => {});
		return new NextResponse(null, { headers });
	}
	return new NextResponse(response.body, { headers });
}

async function tryMp4CandidateDownload(
	resourceBaseUrl: string,
	queryParams: string,
	videoId: string,
	filename: string,
	signal: AbortSignal,
	headOnly: boolean,
): Promise<NextResponse | null> {
	const mp4Candidates = [
		`${resourceBaseUrl}${videoId}.mp4${queryParams}`,
		`${resourceBaseUrl}output.mp4${queryParams}`,
	];

	for (const mp4Url of mp4Candidates) {
		if (signal.aborted) return null;
		try {
			const headRes = await fetch(mp4Url, { method: "HEAD", signal });
			if (!headRes.ok) {
				await headRes.body?.cancel().catch(() => {});
				continue;
			}
			if (headOnly) {
				return createMp4StreamResponse(headRes, filename, true);
			}
			await headRes.body?.cancel().catch(() => {});

			const mp4Response = await fetch(mp4Url, { signal });
			if (!mp4Response.ok || !mp4Response.body) {
				await mp4Response.body?.cancel().catch(() => {});
				continue;
			}

			return createMp4StreamResponse(mp4Response, filename);
		} catch {
			if (signal.aborted) return null;
		}
	}

	return null;
}

export async function GET(request: NextRequest) {
	const videoId = request.nextUrl.searchParams.get("id");
	const videoName = request.nextUrl.searchParams.get("name");

	if (!videoId || videoId.length < 10) {
		return NextResponse.json(
			{ error: "Missing or invalid video ID" },
			{ status: 400 },
		);
	}

	if (await isLoomDownloadRateLimited(request.headers)) {
		return NextResponse.json(
			{ error: LOOM_DOWNLOAD_RATE_LIMITED_MESSAGE },
			{ status: 429 },
		);
	}

	const cdnUrl = await tryGetDirectMp4Url(videoId);

	if (!cdnUrl) {
		return NextResponse.json(
			{
				error:
					"Could not retrieve video URL. The video may be private or the link may have expired.",
			},
			{ status: 404 },
		);
	}

	const sanitizedName = videoName
		? videoName.replace(/[^a-zA-Z0-9 \-_.]/g, "").trim()
		: "";
	const headOnly = request.method === "HEAD";

	if (!isStreamingUrl(cdnUrl)) {
		const mp4Filename = sanitizedName
			? `${sanitizedName}.mp4`
			: `loom-video-${videoId}.mp4`;

		if (getInputExtension(cdnUrl) === ".mp4") {
			return NextResponse.redirect(cdnUrl);
		}

		let directResponse: Response;
		try {
			directResponse = await fetch(cdnUrl, {
				method: headOnly ? "HEAD" : "GET",
				signal: request.signal,
			});
		} catch (error) {
			if (request.signal.aborted) {
				return new NextResponse(null, { status: 499 });
			}
			throw error;
		}
		if (directResponse.ok && (headOnly || directResponse.body)) {
			return createMp4StreamResponse(directResponse, mp4Filename, headOnly);
		}
		await directResponse.body?.cancel().catch(() => {});

		return NextResponse.redirect(cdnUrl);
	}

	const parsedUrl = new URL(cdnUrl);
	const queryParams = parsedUrl.search;
	const pathUpToSlash = parsedUrl.pathname.substring(
		0,
		parsedUrl.pathname.lastIndexOf("/") + 1,
	);
	const streamingBaseUrl = `${parsedUrl.origin}${pathUpToSlash}`;

	let resourceBaseUrl = streamingBaseUrl;
	if (pathUpToSlash.endsWith("/hls/")) {
		resourceBaseUrl = `${parsedUrl.origin}${pathUpToSlash.slice(0, -4)}`;
	}

	const mp4Filename = sanitizedName
		? `${sanitizedName}.mp4`
		: `loom-video-${videoId}.mp4`;

	const mp4Result = await tryMp4CandidateDownload(
		resourceBaseUrl,
		queryParams,
		videoId,
		mp4Filename,
		request.signal,
		headOnly,
	);
	if (mp4Result) return mp4Result;
	if (request.signal.aborted) {
		return new NextResponse(null, { status: 499 });
	}

	if (isMediaServerConfigured()) {
		try {
			const convertedResponse = await fetchConvertedVideoViaMediaServer(
				cdnUrl,
				getInputExtension(cdnUrl),
			);

			if (convertedResponse.ok && (headOnly || convertedResponse.body)) {
				return createMp4StreamResponse(
					convertedResponse,
					mp4Filename,
					headOnly,
				);
			}

			const status = convertedResponse.status === 503 ? 503 : 502;
			const retryAfter = convertedResponse.headers.get("Retry-After");
			let errorMessage = "Failed to convert streaming video";
			try {
				const errorData = (await convertedResponse.json()) as {
					error?: string;
					details?: string;
				};
				errorMessage =
					errorData.details ||
					errorData.error ||
					"Failed to convert streaming video";
			} catch {}

			if (status === 503) {
				console.warn("[loom-download] converter busy", { errorMessage });
				const headers = retryAfter ? { "Retry-After": retryAfter } : undefined;
				return NextResponse.json(
					{ error: "Video conversion is busy. Please try again shortly." },
					{ status, headers },
				);
			}

			throw new Error(errorMessage);
		} catch (error) {
			if (!errorMessageShouldFallback(error)) {
				console.error("[loom-download] conversion failed", { error });
				return NextResponse.json(
					{ error: "Failed to convert streaming video" },
					{ status: 502 },
				);
			}
		}
	}

	try {
		const mp4Buffer = await convertRemoteVideoToMp4Buffer(cdnUrl);
		const body = new Uint8Array(mp4Buffer).buffer;

		return new NextResponse(body, {
			headers: {
				"Content-Type": "video/mp4",
				"Content-Disposition": `attachment; filename="${mp4Filename}"`,
				"Cache-Control": "no-store",
			},
		});
	} catch (error) {
		console.error("[loom-download] conversion failed", { error });
		return NextResponse.json(
			{ error: "Failed to convert streaming video" },
			{ status: 502 },
		);
	}
}

function errorMessageShouldFallback(error: unknown): boolean {
	if (!(error instanceof Error)) {
		return true;
	}

	return error.message === "MEDIA_SERVER_URL is not configured";
}
