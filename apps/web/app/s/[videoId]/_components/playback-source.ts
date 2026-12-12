"use client";

export type ResolvedPlaybackSource = {
	url: string;
	type: "mp4" | "raw";
	supportsCrossOrigin: boolean;
	fromInitialUrl?: true;
	fromServer?: true;
	unprobed?: true;
};

type ProbeResult = {
	url: string;
	response: Response;
};

type ProbeFailure = {
	url: string;
	reason: "network-error" | "unavailable";
};

type ProbeOutcome = ProbeFailure | ProbeResult;

type ResolvePlaybackSourceInput = {
	videoSrc: string;
	initialUrl?: string | null;
	rawFallbackSrc?: string;
	enableCrossOrigin?: boolean;
	fetchImpl?: typeof fetch;
	now?: () => number;
	createVideoElement?: () => Pick<HTMLVideoElement, "canPlayType">;
	preferredSource?: "mp4" | "raw";
	// The current source failed or is being replaced, so the playlist route is
	// asked again, past any cache, and probed for the URL it redirects to.
	refresh?: boolean;
};

function appendCacheBust(url: string, timestamp: number): string {
	return url.includes("?")
		? `${url}&_t=${timestamp}`
		: `${url}?_t=${timestamp}`;
}

function isPlayableProbeResponse(response: Response): boolean {
	return response.ok || response.status === 206;
}

function isProbeResult(outcome: ProbeOutcome): outcome is ProbeResult {
	return "response" in outcome;
}

function canUseUnprobedSource(url: string): boolean {
	return url.startsWith("/") && !url.startsWith("//");
}

function isWebMContentType(contentType: string, url: string): boolean {
	return (
		contentType.toLowerCase().includes("video/webm") ||
		/\.webm(?:$|[?#])/i.test(url)
	);
}

async function probePlaybackSource(
	url: string,
	fetchImpl: typeof fetch,
	now: () => number,
	cacheBust = true,
): Promise<ProbeOutcome> {
	const requestUrl = cacheBust ? appendCacheBust(url, now()) : url;

	try {
		const response = await fetchImpl(requestUrl, {
			headers: { range: "bytes=0-0" },
		});
		void response.body?.cancel().catch(() => {});

		if (!isPlayableProbeResponse(response)) {
			return {
				url: requestUrl,
				reason: "unavailable",
			};
		}

		return {
			url: response.redirected ? response.url : requestUrl,
			response,
		};
	} catch {
		return {
			url: requestUrl,
			reason: "network-error",
		};
	}
}

export function detectCrossOriginSupport(
	url: string,
	probeWasRedirected = false,
): boolean {
	if (probeWasRedirected) return true;
	try {
		const hostname = new URL(url, "https://cap.so").hostname;
		const isR2OrS3 =
			hostname.includes("r2.cloudflarestorage.com") ||
			hostname.includes("s3.amazonaws.com") ||
			hostname.includes(".s3.");
		return !isR2OrS3;
	} catch {
		return true;
	}
}

export function canPlayRawContentType(
	contentType: string,
	url: string,
	createVideoElement: () => Pick<HTMLVideoElement, "canPlayType"> = () =>
		document.createElement("video"),
): boolean {
	if (!isWebMContentType(contentType, url)) {
		return true;
	}

	const video = createVideoElement();
	return (
		video.canPlayType(contentType) !== "" ||
		video.canPlayType("video/webm") !== ""
	);
}

export function shouldFallbackToRawPlaybackSource(
	resolvedSourceType: ResolvedPlaybackSource["type"] | null | undefined,
	rawFallbackSrc: string | undefined,
	hasTriedRawFallback: boolean,
): boolean {
	return Boolean(
		rawFallbackSrc && resolvedSourceType === "mp4" && !hasTriedRawFallback,
	);
}

export async function resolvePlaybackSource({
	videoSrc,
	initialUrl,
	rawFallbackSrc,
	enableCrossOrigin = false,
	fetchImpl = fetch,
	now = () => Date.now(),
	createVideoElement,
	preferredSource = "mp4",
	refresh = false,
}: ResolvePlaybackSourceInput): Promise<ResolvedPlaybackSource | null> {
	const resolveRaw = async (): Promise<ResolvedPlaybackSource | null> => {
		if (!rawFallbackSrc) {
			return null;
		}

		const rawResult = await probePlaybackSource(rawFallbackSrc, fetchImpl, now);

		if (!isProbeResult(rawResult)) {
			return null;
		}

		const contentType = rawResult.response.headers.get("content-type") ?? "";

		if (
			!canPlayRawContentType(contentType, rawResult.url, createVideoElement)
		) {
			return null;
		}

		return {
			url: rawResult.url,
			type: "raw",
			supportsCrossOrigin:
				enableCrossOrigin &&
				detectCrossOriginSupport(rawResult.url, rawResult.response.redirected),
		};
	};

	if (preferredSource === "raw") {
		const rawSource = await resolveRaw();
		if (rawSource) return rawSource;
	}
	// The page's signed URL and the playlist route both go straight to the
	// element: a failed load comes back as a media error, which retries the
	// route once with a probe before trying the raw upload.
	if (preferredSource === "mp4" && initialUrl) {
		return {
			url: initialUrl,
			type: "mp4",
			supportsCrossOrigin:
				enableCrossOrigin && detectCrossOriginSupport(initialUrl),
			fromInitialUrl: true,
			unprobed: true,
		};
	}
	if (preferredSource === "mp4" && !refresh) {
		return {
			url: videoSrc,
			type: "mp4",
			supportsCrossOrigin:
				enableCrossOrigin && detectCrossOriginSupport(videoSrc),
			unprobed: true,
		};
	}

	const mp4Result = await probePlaybackSource(videoSrc, fetchImpl, now);

	if (isProbeResult(mp4Result)) {
		return {
			url: mp4Result.url,
			type: "mp4",
			supportsCrossOrigin:
				enableCrossOrigin &&
				detectCrossOriginSupport(mp4Result.url, mp4Result.response.redirected),
		};
	}

	if (mp4Result.reason === "network-error" && canUseUnprobedSource(videoSrc)) {
		return {
			url: mp4Result.url,
			type: "mp4",
			supportsCrossOrigin: false,
		};
	}

	return preferredSource === "raw" ? null : await resolveRaw();
}
