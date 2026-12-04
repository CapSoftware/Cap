import { gzipSync } from "node:zlib";
import * as Db from "@cap/database/schema";
import { serverEnv } from "@cap/env";
import {
	Database,
	provideOptionalAuth,
	Storage,
	Videos,
} from "@cap/web-backend";
import { CurrentUser, Video } from "@cap/web-domain";
import {
	HttpApi,
	HttpApiBuilder,
	HttpApiEndpoint,
	HttpApiError,
	HttpApiGroup,
	HttpServerResponse,
} from "@effect/platform";
import { eq } from "drizzle-orm";
import { Effect, Layer, Option, Schema } from "effect";
import { declaredPlaylistSeconds } from "@/lib/free-plan-declared-length";
import { exceedsFreePlanMeasuredDuration } from "@/lib/free-plan-duration";
import {
	isVideoOverFreePlanDuration,
	recordFreePlanOverLength,
} from "@/lib/free-plan-measure";
import {
	firstViewDecision,
	measureFreePlanObjectIfNeeded,
	remeasureHeldVideoIfNeeded,
	runAfterResponse,
} from "@/lib/free-plan-measure-probe";
import {
	resolveMobileRequestOrigin,
	resolveMobileWebResourceUrl,
} from "@/lib/mobile-request-origin";
import {
	getEarlySegmentTracks,
	getSegmentPlaybackState,
	isAbandonedSegmentUpload,
	readRecordedLength,
	totalSegmentDuration,
} from "@/lib/segment-playback";
import { apiToHandler } from "@/lib/server";
import { isVideoLockedByShareableLinkLimit } from "@/lib/shareable-link-quota";
import {
	playbackUrlValidity,
	streamUrlValidity,
} from "@/lib/signed-url-validity";
import { isEditSourceObjectKey } from "@/lib/video-edit-processing";
import {
	CACHE_CONTROL_HEADERS,
	cacheControlHeaders,
	PRIVATE_PLAYLIST_CACHE_CONTROL,
	PUBLIC_PLAYLIST_CACHE_CONTROL,
} from "@/utils/helpers";
import {
	generateM3U8Playlist,
	generateMasterPlaylist,
} from "@/utils/video/ffmpeg/helpers";

export const dynamic = "force-dynamic";

const MAX_LEGACY_PLAYLIST_URIS = 10_000;
const PLAYLIST_CONTENT_TYPE = "application/vnd.apple.mpegurl";
const COMPRESSED_PLAYLIST_MIN_BYTES = 1024;
const FULLY_SIGNED_SEGMENTS = 15;
const START_MAX_BANDWIDTH = 2_600_000;
const START_MAX_SHORT_SIDE = 1080;
const HLS_PLAYLIST_FILE_PATTERN = /^[A-Za-z0-9_-]+\.m3u8$/;
const HLS_MEDIA_FILE_PATTERN = /^[A-Za-z0-9_-]+\.m4s$/;
const SEGMENTS_FILE_PATTERN = /^(video|audio)\/segment_(\d{3,})\.m4s$/;
const SAFE_OBJECT_KEY_PATTERN = /^[A-Za-z0-9_./-]+$/;
const RELATIVE_PLAYLIST_URI_PATTERN = /^[A-Za-z0-9_./-]+$/;

type PlaylistCacheScope = "public" | "private";
type PlaylistCache = PlaylistCacheScope | "live";

const cacheControlForScope = (scope: PlaylistCacheScope) =>
	scope === "public"
		? PUBLIC_PLAYLIST_CACHE_CONTROL
		: PRIVATE_PLAYLIST_CACHE_CONTROL;

const playlistCacheHeaders = (cache: PlaylistCache) =>
	cache === "live"
		? CACHE_CONTROL_HEADERS
		: cacheControlHeaders(cacheControlForScope(cache));

const acceptsGzip = (acceptEncoding: string) => {
	let gzipQuality: number | null = null;
	let wildcardQuality: number | null = null;
	for (const entry of acceptEncoding.toLowerCase().split(",")) {
		const [name = "", ...params] = entry.split(";").map((part) => part.trim());
		const qParam = params.find((param) => param.startsWith("q="));
		const quality = qParam ? Number(qParam.slice(2)) : 1;
		if (!Number.isFinite(quality)) continue;
		if (name === "gzip" || name === "x-gzip") {
			gzipQuality = Math.max(gzipQuality ?? 0, quality);
		} else if (name === "*") {
			wildcardQuality = quality;
		}
	}
	return (gzipQuality ?? wildcardQuality ?? 0) > 0;
};

const playlistResponse = (
	playlist: string,
	cache: PlaylistCache,
	acceptEncoding: string,
) => {
	const body = new TextEncoder().encode(playlist);
	const headers = {
		...playlistCacheHeaders(cache),
		"Content-Type": PLAYLIST_CONTENT_TYPE,
		Vary: "Accept-Encoding",
	};
	if (
		body.byteLength >= COMPRESSED_PLAYLIST_MIN_BYTES &&
		acceptsGzip(acceptEncoding)
	) {
		return HttpServerResponse.uint8Array(gzipSync(body), {
			headers: { ...headers, "Content-Encoding": "gzip" },
		});
	}
	return HttpServerResponse.uint8Array(body, { headers });
};

const redirectResponse = (url: string, cache: PlaylistCache) =>
	HttpServerResponse.redirect(url, {
		status: 302,
		headers: playlistCacheHeaders(cache),
	});

const cachedRedirect = (url: string, scope: PlaylistCacheScope) =>
	redirectResponse(url, scope);

const isUriLine = (line: string) =>
	line.length > 0 && !line.startsWith("#") && !/^[a-z]+:/i.test(line);

const isPlaylistReferenceLine = (line: string) =>
	line.length > 0 && !line.startsWith("#");

const safeRelativePlaylistUri = (uri: string) => {
	if (
		!RELATIVE_PLAYLIST_URI_PATTERN.test(uri) ||
		uri.startsWith("/") ||
		uri.includes("?") ||
		uri.includes("#") ||
		uri
			.split("/")
			.some((part) => part.length === 0 || part === "." || part === "..")
	) {
		return null;
	}
	return uri;
};

const resolvePlaylistUri = (playlistKey: string, uri: string) => {
	const safeUri = safeRelativePlaylistUri(uri);
	if (!safeUri) return null;
	return `${playlistKey.slice(0, playlistKey.lastIndexOf("/") + 1)}${safeUri}`;
};

const rewriteMasterPlaylistUris = (
	master: string,
	mapUri: (uri: string) => string | null,
) => {
	let valid = true;
	const rewriteUri = (uri: string) => {
		if (/^[a-z]+:/i.test(uri)) return uri;
		const mapped = mapUri(uri);
		if (!mapped) valid = false;
		return mapped ?? uri;
	};
	const lines = master.split("\n").map((line) => {
		if (line.startsWith("#EXT-X-MEDIA:")) {
			return line.replace(/URI="([^"]+)"/g, (match: string, uri: string) =>
				match.replace(`URI="${uri}"`, `URI="${rewriteUri(uri)}"`),
			);
		}
		const uri = line.trim();
		return isPlaylistReferenceLine(uri) ? rewriteUri(uri) : line;
	});
	return valid ? lines.join("\n") : null;
};

const leadWithStartRendition = (master: string) => {
	const lines = master.split(/\r?\n/).filter((line) => line.trim().length > 0);
	const others: string[] = [];
	const variants: {
		bandwidth: number;
		shortSide: number;
		lines: string[];
	}[] = [];
	for (let index = 0; index < lines.length; index++) {
		const line = lines[index] ?? "";
		if (!line.startsWith("#EXT-X-STREAM-INF:")) {
			others.push(line);
			continue;
		}
		const uri = lines[index + 1];
		const bandwidth = Number(line.match(/[:,]BANDWIDTH=(\d+)/)?.[1]);
		const resolution = line.match(/[:,]RESOLUTION=(\d+)x(\d+)/);
		if (!uri || uri.startsWith("#") || !Number.isFinite(bandwidth)) {
			return master;
		}
		variants.push({
			bandwidth,
			shortSide: resolution
				? Math.min(Number(resolution[1]), Number(resolution[2]))
				: 0,
			lines: [line, uri],
		});
		index++;
	}
	const [listedFirst] = variants;
	if (!listedFirst) return master;

	const quick = variants.filter(
		(variant) =>
			variant.bandwidth <= START_MAX_BANDWIDTH &&
			variant.shortSide <= START_MAX_SHORT_SIDE,
	);
	const start =
		quick.length > 0
			? quick.reduce((best, variant) =>
					variant.bandwidth > best.bandwidth ? variant : best,
				)
			: variants.reduce((best, variant) =>
					variant.bandwidth < best.bandwidth ? variant : best,
				);
	if (start === listedFirst) return master;

	return `${[
		...others,
		...start.lines,
		...variants
			.filter((variant) => variant !== start)
			.flatMap((variant) => variant.lines),
	].join("\n")}\n`;
};

const getHlsMasterKey = (video: Video.Video) => {
	const key = (video.source as { hlsMasterKey?: unknown }).hlsMasterKey;
	if (typeof key !== "string" || !key.endsWith(".m3u8")) return null;
	const prefix = `${video.ownerId}/${video.id}/`;
	if (
		!key.startsWith(prefix) ||
		!SAFE_OBJECT_KEY_PATTERN.test(key) ||
		key.split("/").some((part) => part.length === 0 || part === "..")
	) {
		return null;
	}
	return key;
};

const segmentsFileName = (track: "video" | "audio", index: number) =>
	`${track}/segment_${String(index).padStart(3, "0")}.m4s`;

const parseSegmentsFile = (file: string) => {
	const match = SEGMENTS_FILE_PATTERN.exec(file);
	if (!match) return null;
	const track = match[1] as "video" | "audio";
	const index = Number(match[2]);
	if (!Number.isSafeInteger(index) || segmentsFileName(track, index) !== file) {
		return null;
	}
	return { track, index };
};

const estimatedSegmentsBandwidth = (video: Video.Video, hasAudio: boolean) => {
	const width = video.width ? Option.getOrNull(video.width) : null;
	const height = video.height ? Option.getOrNull(video.height) : null;
	const videoBandwidth =
		width && height && width > 0 && height > 0
			? Math.max(700_000, Math.round(width * height * 30 * 0.15))
			: 2_000_000;
	return videoBandwidth + (hasAudio ? 128_000 : 0);
};

const wantsShortSegments = (
	segments: (typeof GetPlaylistParams)["Type"]["segments"],
) => Option.exists(segments, (value) => value === "short");

const GetPlaylistParams = Schema.Struct({
	videoId: Video.VideoId,
	videoType: Schema.Literal(
		"video",
		"audio",
		"master",
		"mp4",
		"raw-preview",
		"rendition",
		"ladder-master",
		"ladder-rendition",
		"ladder-media",
		"segments-master",
		"segments-video",
		"segments-audio",
		"segments-status",
		"segments-file",
	),
	requireComplete: Schema.OptionFromUndefinedOr(Schema.String),
	earlyPlayback: Schema.OptionFromUndefinedOr(Schema.String),
	thumbnail: Schema.OptionFromUndefinedOr(Schema.String),
	fileType: Schema.OptionFromUndefinedOr(Schema.String),
	file: Schema.OptionFromUndefinedOr(Schema.String),
	segments: Schema.OptionFromUndefinedOr(Schema.String),
});

class Api extends HttpApi.make("CapWebApi").add(
	HttpApiGroup.make("root").add(
		HttpApiEndpoint.get("getVideoSrc")`/api/playlist`
			.setUrlParams(GetPlaylistParams)
			.addError(HttpApiError.Forbidden)
			.addError(HttpApiError.BadRequest)
			.addError(HttpApiError.Unauthorized)
			.addError(HttpApiError.InternalServerError)
			.addError(HttpApiError.NotFound)
			.addError(HttpApiError.ServiceUnavailable),
	),
) {}

const ApiLive = HttpApiBuilder.api(Api).pipe(
	Layer.provide(
		HttpApiBuilder.group(Api, "root", (handlers) =>
			Effect.gen(function* () {
				const storage = yield* Storage;
				const videos = yield* Videos;

				return handlers.handle("getVideoSrc", ({ request, urlParams }) =>
					Effect.gen(function* () {
						const requestHost =
							request.headers["x-forwarded-host"] ?? request.headers.host;
						let requestUrl = request.originalUrl;
						if (requestHost) {
							try {
								const url = new URL(requestUrl);
								url.host = requestHost.split(",")[0]?.trim() ?? url.host;
								requestUrl = url.toString();
							} catch {
								requestUrl = request.originalUrl;
							}
						}
						const [video] = yield* videos
							.getByIdForViewing(urlParams.videoId)
							.pipe(
								Effect.flatten,
								Effect.catchTag("NoSuchElementException", () =>
									Effect.fail(new HttpApiError.NotFound()),
								),
							);

						const viewer = yield* Effect.serviceOption(CurrentUser);
						if (!Option.exists(viewer, (user) => user.id === video.ownerId)) {
							const locked = yield* Effect.tryPromise(() =>
								isVideoLockedByShareableLinkLimit(video.id),
							).pipe(
								Effect.tapError(Effect.logError),
								Effect.orElseSucceed(() => false),
							);
							if (locked)
								return yield* Effect.fail(new HttpApiError.Forbidden());
							const overDurationLimit = yield* Effect.tryPromise(() =>
								isVideoOverFreePlanDuration({
									id: video.id,
									ownerId: video.ownerId,
									orgId: video.orgId,
									metadata: Option.getOrNull(video.metadata),
								}),
							).pipe(
								Effect.tapError(Effect.logError),
								Effect.orElseSucceed(() => false),
							);
							if (overDurationLimit) {
								remeasureHeldVideoIfNeeded({
									id: video.id,
									createdAt: video.createdAt,
									metadata: Option.getOrNull(video.metadata),
								});
								return yield* Effect.fail(new HttpApiError.Forbidden());
							}
						}

						return yield* getPlaylistResponse(
							video,
							urlParams,
							resolveMobileRequestOrigin(
								serverEnv().WEB_URL,
								requestUrl,
								requestHost,
							),
							Option.exists(viewer, (user) => user.id === video.ownerId),
							video.public && Option.isNone(viewer) && !request.headers.cookie
								? "public"
								: "private",
							request.headers["accept-encoding"] ?? "",
						);
					}).pipe(
						provideOptionalAuth,
						Effect.tapErrorCause(Effect.logError),
						Effect.catchTags({
							VerifyVideoPasswordError: () =>
								Effect.fail(new HttpApiError.Forbidden()),
							PolicyDenied: () => Effect.fail(new HttpApiError.Unauthorized()),
							DatabaseError: () =>
								Effect.fail(new HttpApiError.InternalServerError()),
							StorageError: () =>
								Effect.fail(new HttpApiError.InternalServerError()),
							UnknownException: () =>
								Effect.fail(new HttpApiError.InternalServerError()),
						}),
						Effect.provideService(Storage, storage),
					),
				);
			}),
		),
	),
);

const resolveRawPreviewKey = (video: Video.Video) =>
	Effect.gen(function* () {
		const db = yield* Database;
		const [bucket] = yield* Storage.getAccessForVideo(video);
		const [uploadRecord] = yield* db.use((db) =>
			db
				.select({ rawFileKey: Db.videoUploads.rawFileKey })
				.from(Db.videoUploads)
				.where(eq(Db.videoUploads.videoId, video.id)),
		);

		if (uploadRecord?.rawFileKey) {
			if (isEditSourceObjectKey(uploadRecord.rawFileKey)) {
				return yield* Effect.fail(new HttpApiError.NotFound());
			}
			return uploadRecord.rawFileKey;
		}

		if (video.source.type !== "webMP4") {
			return yield* Effect.fail(new HttpApiError.NotFound());
		}

		const candidateKeys = [
			`${video.ownerId}/${video.id}/raw-upload.mp4`,
			`${video.ownerId}/${video.id}/raw-upload.webm`,
		];
		const headResults = yield* Effect.all(
			candidateKeys.map((key) => bucket.headObject(key).pipe(Effect.option)),
			{ concurrency: "unbounded" },
		);
		for (const [index, candidateKey] of candidateKeys.entries()) {
			const rawHead = headResults[index];
			if (
				rawHead &&
				Option.isSome(rawHead) &&
				(rawHead.value.ContentLength ?? 0) > 0
			) {
				return candidateKey;
			}
		}

		return yield* Effect.fail(new HttpApiError.NotFound());
	});

const runFreePlanCheck = (check: () => void) =>
	Effect.sync(() => {
		try {
			check();
		} catch (error) {
			console.error("[playlist] Free plan check failed:", error);
		}
	});

const scheduleFreePlanMeasure = (video: Video.Video, key: string) =>
	runFreePlanCheck(() =>
		measureFreePlanObjectIfNeeded(
			{
				id: video.id,
				createdAt: video.createdAt,
				metadata: Option.getOrNull(video.metadata),
			},
			key,
		),
	);

const measureBeforeServing = (
	video: Video.Video,
	key: string,
	viewerIsOwner: boolean,
) =>
	viewerIsOwner
		? scheduleFreePlanMeasure(video, key)
		: Effect.tryPromise(() =>
				firstViewDecision(
					{
						id: video.id,
						createdAt: video.createdAt,
						metadata: Option.getOrNull(video.metadata),
					},
					key,
				),
			).pipe(
				Effect.orElseSucceed(() => "play" as const),
				Effect.flatMap(
					(
						decision,
					): Effect.Effect<
						void,
						HttpApiError.Forbidden | HttpApiError.ServiceUnavailable
					> =>
						decision === "held"
							? Effect.fail(new HttpApiError.Forbidden())
							: decision === "pending"
								? Effect.fail(new HttpApiError.ServiceUnavailable())
								: Effect.void,
				),
			);

// A playlist declares its own length. Over the limit, it is held before any
// media URL in it is signed for someone other than the owner.
const holdDeclaredOverLength = (
	video: Video.Video,
	key: string,
	seconds: () => number,
	viewerIsOwner: boolean,
) =>
	Effect.gen(function* () {
		const length = yield* Effect.try(seconds).pipe(
			Effect.orElseSucceed(() => 0),
		);
		if (!exceedsFreePlanMeasuredDuration(length)) return;
		if (viewerIsOwner) {
			runAfterResponse(() => recordFreePlanOverLength(video.id, key, length));
			return;
		}
		const held = yield* Effect.promise(() =>
			recordFreePlanOverLength(video.id, key, length),
		);
		if (held) return yield* Effect.fail(new HttpApiError.Forbidden());
	});

const getPlaylistResponse = (
	video: Video.Video,
	urlParams: (typeof GetPlaylistParams)["Type"],
	publicOrigin: string,
	viewerIsOwner: boolean,
	cacheScope: PlaylistCacheScope,
	acceptEncoding: string,
) =>
	Effect.gen(function* () {
		const [bucket, customBucket] = yield* Storage.getAccessForVideo(video);
		const source = Video.Video.getSource(video);
		const isMp4Source = source instanceof Video.Mp4Source;
		const mp4Key = isMp4Source
			? source.getFileKey()
			: `${video.ownerId}/${video.id}/result.mp4`;

		const signKeys = (
			keys: readonly string[],
			validity: ReturnType<typeof streamUrlValidity>,
		) =>
			Effect.forEach(
				keys,
				(key) =>
					bucket
						.getSignedObjectUrl(key, validity)
						.pipe(Effect.map((url) => [key, url] as const)),
				{ concurrency: 16 },
			).pipe(Effect.map((entries) => new Map(entries)));

		const signableTagUri = (line: string) => {
			if (!/^#EXT-X-(MAP|KEY):/.test(line)) return null;
			return line.match(/URI="([^"]+)"/)?.[1] ?? null;
		};

		const signLegacyPlaylist = (
			playlist: { key: string; text: string },
			validity: ReturnType<typeof streamUrlValidity>,
		) =>
			Effect.gen(function* () {
				const lines = playlist.text.split("\n");
				if (
					lines.filter((line) => isPlaylistReferenceLine(line.trim())).length >
					MAX_LEGACY_PLAYLIST_URIS
				) {
					return yield* Effect.fail(new HttpApiError.BadRequest());
				}

				const keysByUri = new Map<string, string>();
				const addUri = (uri: string) => {
					if (!isUriLine(uri) || keysByUri.has(uri)) return;
					const key = resolvePlaylistUri(playlist.key, uri);
					if (key) keysByUri.set(uri, key);
				};
				for (const line of lines) {
					addUri(line.trim());
					const tagUri = signableTagUri(line);
					if (tagUri) addUri(tagUri);
				}

				const signedKeys = yield* signKeys([...keysByUri.values()], validity);
				const signedLines = lines.map((line) => {
					const uri = line.trim();
					if (isUriLine(uri)) {
						const key = keysByUri.get(uri);
						return (key && signedKeys.get(key)) || line;
					}
					const tagUri = signableTagUri(line);
					if (!tagUri) return line;
					const key = keysByUri.get(tagUri);
					const signed = key ? signedKeys.get(key) : undefined;
					return signed
						? line.replace(`URI="${tagUri}"`, `URI="${signed}"`)
						: line;
				});
				return signedLines.join("\n");
			});

		if (urlParams.videoType === "raw-preview") {
			const rawFileKey = yield* resolveRawPreviewKey(video);
			yield* measureBeforeServing(video, rawFileKey, viewerIsOwner);
			const url = yield* bucket.getSignedObjectUrl(
				rawFileKey,
				playbackUrlValidity(),
			);
			return cachedRedirect(url, cacheScope);
		}

		if (
			urlParams.videoType === "ladder-master" ||
			urlParams.videoType === "ladder-rendition" ||
			urlParams.videoType === "ladder-media"
		) {
			const masterKey = getHlsMasterKey(video);
			if (!masterKey) return yield* Effect.fail(new HttpApiError.NotFound());
			const hlsPrefix = masterKey.slice(0, masterKey.lastIndexOf("/") + 1);
			const readPlaylist = (key: string) =>
				bucket.getObject(key).pipe(
					Effect.flatMap(
						Option.match({
							onNone: () => Effect.fail(new HttpApiError.NotFound()),
							onSome: (text) => Effect.succeed({ key, text }),
						}),
					),
				);
			const file = Option.getOrNull(urlParams.file);

			if (urlParams.videoType === "ladder-media") {
				if (!file || !HLS_MEDIA_FILE_PATTERN.test(file)) {
					return yield* Effect.fail(new HttpApiError.NotFound());
				}
				const url = yield* bucket.getSignedObjectUrl(
					`${hlsPrefix}${file}`,
					streamUrlValidity(),
				);
				return cachedRedirect(url, cacheScope);
			}

			if (urlParams.videoType === "ladder-master") {
				const master = yield* readPlaylist(masterKey);
				const short = wantsShortSegments(urlParams.segments)
					? "&segments=short"
					: "";
				const rewritten = rewriteMasterPlaylistUris(master.text, (uri) =>
					HLS_PLAYLIST_FILE_PATTERN.test(uri)
						? `/api/playlist?videoId=${encodeURIComponent(video.id)}&videoType=ladder-rendition&file=${encodeURIComponent(uri)}${short}`
						: null,
				);
				if (!rewritten)
					return yield* Effect.fail(new HttpApiError.BadRequest());
				return playlistResponse(
					leadWithStartRendition(rewritten),
					cacheScope,
					acceptEncoding,
				);
			}

			if (!file || !HLS_PLAYLIST_FILE_PATTERN.test(file)) {
				return yield* Effect.fail(new HttpApiError.NotFound());
			}
			const playlistKey = `${hlsPrefix}${file}`;
			const playlist = yield* readPlaylist(playlistKey);
			yield* holdDeclaredOverLength(
				video,
				playlistKey,
				() => declaredPlaylistSeconds(playlist.text),
				viewerIsOwner,
			);

			const lines = playlist.text.split("\n");
			const segmentCount = lines.filter((line) =>
				isUriLine(line.trim()),
			).length;
			if (segmentCount > MAX_LEGACY_PLAYLIST_URIS) {
				return yield* Effect.fail(new HttpApiError.BadRequest());
			}
			for (const line of lines) {
				const uri = line.trim();
				const tagUri = signableTagUri(line);
				if (
					(isUriLine(uri) && !HLS_MEDIA_FILE_PATTERN.test(uri)) ||
					(tagUri && isUriLine(tagUri) && !HLS_MEDIA_FILE_PATTERN.test(tagUri))
				) {
					return yield* Effect.fail(new HttpApiError.BadRequest());
				}
			}

			const short =
				wantsShortSegments(urlParams.segments) &&
				segmentCount > FULLY_SIGNED_SEGMENTS;
			const urisToSign = new Set<string>();
			let scannedSegments = 0;
			for (const line of lines) {
				const tagUri = signableTagUri(line);
				if (tagUri && isUriLine(tagUri)) urisToSign.add(tagUri);
				const uri = line.trim();
				if (isUriLine(uri)) {
					if (!short || scannedSegments === 0) urisToSign.add(uri);
					scannedSegments++;
				}
			}
			const signedKeys = yield* signKeys(
				[...urisToSign].map((uri) => `${hlsPrefix}${uri}`),
				streamUrlValidity(),
			);
			const signedUrl = (uri: string) => signedKeys.get(`${hlsPrefix}${uri}`);
			let segmentIndex = 0;
			const signedLines = lines.map((line) => {
				const tagUri = signableTagUri(line);
				if (tagUri) {
					const signed = signedUrl(tagUri);
					return signed
						? line.replace(`URI="${tagUri}"`, `URI="${signed}"`)
						: line;
				}
				const uri = line.trim();
				if (!isUriLine(uri)) return line;
				const index = segmentIndex++;
				if (!short || index === 0) return signedUrl(uri) ?? line;
				return `/api/playlist?videoId=${encodeURIComponent(video.id)}&videoType=ladder-media&file=${encodeURIComponent(uri)}`;
			});
			return playlistResponse(
				signedLines.join("\n"),
				cacheScope,
				acceptEncoding,
			);
		}

		if (
			urlParams.videoType === "segments-master" ||
			urlParams.videoType === "segments-video" ||
			urlParams.videoType === "segments-audio" ||
			urlParams.videoType === "segments-status" ||
			urlParams.videoType === "segments-file"
		) {
			const segSource = new Video.SegmentsSource({
				videoId: video.id,
				ownerId: video.ownerId,
			});

			const manifestKey = segSource.getManifestKey();
			const manifestContent = yield* bucket.getObject(manifestKey).pipe(
				Effect.andThen(
					Option.match({
						onNone: () => Effect.fail(new HttpApiError.NotFound()),
						onSome: (c) => Effect.succeed(c),
					}),
				),
			);

			let parsed: unknown;
			try {
				parsed = JSON.parse(manifestContent);
			} catch {
				return yield* Effect.fail(new HttpApiError.InternalServerError());
			}

			let manifest = yield* Schema.decodeUnknown(Video.SegmentManifest)(
				parsed,
			).pipe(Effect.mapError(() => new HttpApiError.InternalServerError()));
			yield* holdDeclaredOverLength(
				video,
				manifestKey,
				() =>
					totalSegmentDuration(
						manifest.video_segments.map(Video.normalizeSegmentEntry),
					),
				viewerIsOwner,
			);
			if (urlParams.videoType === "segments-file") {
				const file = Option.getOrNull(urlParams.file);
				const segment = file ? parseSegmentsFile(file) : null;
				if (!file || !segment) {
					return yield* Effect.fail(new HttpApiError.NotFound());
				}
				const key = `${video.ownerId}/${video.id}/segments/${file}`;
				const segmentIndex = segment.index;
				const entries = (
					segment.track === "video"
						? manifest.video_segments
						: manifest.audio_segments
				).map(Video.normalizeSegmentEntry);
				if (!entries.some((segment) => segment.index === segmentIndex)) {
					return yield* Effect.fail(new HttpApiError.NotFound());
				}
				const url = yield* bucket.getSignedObjectUrl(key, streamUrlValidity());
				return redirectResponse(
					url,
					manifest.is_complete ? cacheScope : "live",
				);
			}
			if (
				manifest.version === 1 &&
				manifest.is_complete &&
				!manifest.audio_init_uploaded &&
				manifest.audio_segments.length > 0
			) {
				const audioInitKey = segSource.getAudioInitKey();
				const objects = yield* bucket.listObjects({
					prefix: audioInitKey,
					maxKeys: 1,
				});
				if (
					objects.Contents?.some(
						(object) => object.Key === audioInitKey && (object.Size ?? 0) > 0,
					)
				) {
					manifest = { ...manifest, audio_init_uploaded: true };
				}
			}
			const playbackState = getSegmentPlaybackState(manifest);
			if (playbackState === "incomplete") {
				return HttpServerResponse.empty({
					status: 409,
					headers: CACHE_CONTROL_HEADERS,
				});
			}
			const requireComplete = Option.match(urlParams.requireComplete, {
				onNone: () => false,
				onSome: (value) => value === "1" || value === "true",
			});
			const earlyPlayback =
				!requireComplete &&
				Option.match(urlParams.earlyPlayback, {
					onNone: () => false,
					onSome: (value) => value === "1",
				});
			const earlyTracks = earlyPlayback
				? getEarlySegmentTracks(manifest)
				: null;
			const waitsForComplete = requireComplete || earlyPlayback;
			const hasVideoSegments =
				manifest.video_init_uploaded && manifest.video_segments.length > 0;
			if (urlParams.videoType === "segments-status") {
				const status =
					earlyTracks !== null ||
					(hasVideoSegments && (!waitsForComplete || playbackState === "ready"))
						? 204
						: 202;
				const headers: Record<string, string> = {
					...CACHE_CONTROL_HEADERS,
					"X-Cap-Recording-Complete": playbackState === "ready" ? "1" : "0",
				};
				if (earlyPlayback && status === 204) {
					const complete = playbackState === "ready";
					const fullLength = totalSegmentDuration(
						manifest.video_segments.map(Video.normalizeSegmentEntry),
					);
					const readyDuration = earlyTracks
						? Math.min(
								totalSegmentDuration(earlyTracks.video),
								totalSegmentDuration(earlyTracks.audio),
							)
						: fullLength;
					const recordedDuration = complete
						? fullLength
						: yield* bucket
								.getObject(
									`${video.ownerId}/${video.id}/segments/recording.json`,
								)
								.pipe(
									Effect.map(
										Option.match({
											onNone: () => null,
											onSome: (content) =>
												readRecordedLength(content, readyDuration),
										}),
									),
									Effect.catchAll(() => Effect.succeed(null)),
								);
					headers["X-Cap-Ready-Duration"] = readyDuration.toFixed(3);
					if (recordedDuration !== null)
						headers["X-Cap-Recorded-Duration"] = recordedDuration.toFixed(3);
				}
				return HttpServerResponse.empty({ status, headers });
			}
			if (waitsForComplete && !manifest.is_complete && earlyTracks === null) {
				return yield* Effect.fail(new HttpApiError.NotFound());
			}

			if (urlParams.videoType === "segments-master") {
				if (!hasVideoSegments) {
					return yield* Effect.fail(new HttpApiError.NotFound());
				}

				const shortSegmentsSuffix = wantsShortSegments(urlParams.segments)
					? "&segments=short"
					: "";
				const videoPlaylistUrl = `/api/playlist?videoId=${video.id}&videoType=segments-video`;
				const requireCompleteSuffix = requireComplete
					? "&requireComplete=1"
					: earlyPlayback
						? "&earlyPlayback=1"
						: "";
				const playlistSuffix = `${requireCompleteSuffix}${shortSegmentsSuffix}`;
				const audioPlaylistUrl =
					earlyTracks !== null ||
					(manifest.audio_init_uploaded && manifest.audio_segments.length > 0)
						? `/api/playlist?videoId=${video.id}&videoType=segments-audio${playlistSuffix}`
						: null;

				let playlist =
					"#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n";
				if (earlyPlayback) playlist += "#EXT-X-START:TIME-OFFSET=0\n";
				const width = video.width ? Option.getOrNull(video.width) : null;
				const height = video.height ? Option.getOrNull(video.height) : null;
				const streamAttributes = [
					`BANDWIDTH=${estimatedSegmentsBandwidth(video, audioPlaylistUrl !== null)}`,
					audioPlaylistUrl
						? 'CODECS="avc1.640028,mp4a.40.2"'
						: 'CODECS="avc1.640028"',
					...(width && height ? [`RESOLUTION=${width}x${height}`] : []),
					...(audioPlaylistUrl ? ['AUDIO="audio"'] : []),
				].join(",");
				if (audioPlaylistUrl) {
					playlist += `#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="audio",NAME="default",DEFAULT=YES,AUTOSELECT=YES,URI="${audioPlaylistUrl}"\n`;
				}
				playlist += `#EXT-X-STREAM-INF:${streamAttributes}\n`;
				playlist += `${videoPlaylistUrl}${playlistSuffix}\n`;

				return playlistResponse(
					playlist,
					manifest.is_complete ? cacheScope : "live",
					acceptEncoding,
				);
			}

			const isVideo = urlParams.videoType === "segments-video";
			const initKey = isVideo
				? segSource.getVideoInitKey()
				: segSource.getAudioInitKey();
			const segments = earlyTracks
				? isVideo
					? earlyTracks.video
					: earlyTracks.audio
				: (isVideo ? manifest.video_segments : manifest.audio_segments).map(
						Video.normalizeSegmentEntry,
					);
			const initUploaded = isVideo
				? manifest.video_init_uploaded
				: manifest.audio_init_uploaded;

			if (!initUploaded || segments.length === 0) {
				return yield* Effect.fail(new HttpApiError.NotFound());
			}

			const streamValidity = streamUrlValidity();
			const signedInitUrl = yield* bucket.getSignedObjectUrl(
				initKey,
				streamValidity,
			);
			const initUrl = resolveMobileWebResourceUrl(
				signedInitUrl,
				serverEnv().WEB_URL,
				publicOrigin,
			);
			const shortSegments =
				wantsShortSegments(urlParams.segments) &&
				segments.length > FULLY_SIGNED_SEGMENTS;
			const signSegment = (seg: { index: number }) => {
				const key = isVideo
					? segSource.getVideoSegmentKey(seg.index)
					: segSource.getAudioSegmentKey(seg.index);
				return bucket
					.getSignedObjectUrl(key, streamValidity)
					.pipe(
						Effect.map((url) =>
							resolveMobileWebResourceUrl(
								url,
								serverEnv().WEB_URL,
								publicOrigin,
							),
						),
					);
			};
			const signedSegmentUrls = yield* Effect.all(
				(shortSegments ? segments.slice(0, 1) : segments).map(signSegment),
				{ concurrency: 16 },
			);
			const segmentUrls = segments.map((seg, index) => {
				if (!shortSegments || index === 0)
					return signedSegmentUrls[index] ?? "";
				const track = isVideo ? "video" : "audio";
				const file = segmentsFileName(track, seg.index);
				return `/api/playlist?videoId=${encodeURIComponent(video.id)}&videoType=segments-file&file=${encodeURIComponent(file)}`;
			});

			const targetDuration = Math.ceil(
				segments.reduce((max, seg) => Math.max(max, seg.duration), 0),
			);

			let playlist = `#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:${Math.max(targetDuration, 1)}\n#EXT-X-MEDIA-SEQUENCE:0\n`;
			if (earlyPlayback) {
				// A playlist type must not change, and EVENT lets players seek
				// anywhere from the first segment while it grows.
				playlist += "#EXT-X-PLAYLIST-TYPE:EVENT\n#EXT-X-START:TIME-OFFSET=0\n";
			} else if (manifest.is_complete) {
				playlist += "#EXT-X-PLAYLIST-TYPE:VOD\n";
			}
			playlist += `#EXT-X-MAP:URI="${initUrl}"\n`;

			for (let i = 0; i < segmentUrls.length; i++) {
				const dur = segments[i]?.duration ?? 3.0;
				playlist += `#EXTINF:${dur.toFixed(3)},\n`;
				playlist += `${segmentUrls[i]}\n`;
			}

			// An upload that stopped mid-recording never completes its manifest,
			// and players reload an unended playlist forever, so end it once the
			// manifest has gone quiet. A resumed upload rewrites the manifest and
			// the next load is live again.
			const uploadAbandoned =
				!manifest.is_complete &&
				(yield* bucket.listObjects({ prefix: manifestKey, maxKeys: 1 }).pipe(
					Effect.map((objects) =>
						isAbandonedSegmentUpload(
							objects.Contents?.find((object) => object.Key === manifestKey)
								?.LastModified,
							Date.now(),
						),
					),
					Effect.orElseSucceed(() => false),
				));

			if (manifest.is_complete || uploadAbandoned) {
				playlist += "#EXT-X-ENDLIST\n";
			}

			return playlistResponse(
				playlist,
				manifest.is_complete ? cacheScope : "live",
				acceptEncoding,
			);
		}

		const defaultStorage =
			bucket.provider === "s3" && Option.isNone(customBucket);
		const servesSidecar = Option.exists(
			urlParams.fileType,
			(fileType) =>
				fileType === "transcription" || fileType === "enhanced-audio",
		);
		if (
			(isMp4Source || urlParams.videoType === "mp4") &&
			(defaultStorage || !servesSidecar)
		)
			yield* measureBeforeServing(video, mp4Key, viewerIsOwner);

		if (defaultStorage) {
			if (isMp4Source || urlParams.videoType === "mp4") {
				const url = yield* bucket.getSignedObjectUrl(
					mp4Key,
					playbackUrlValidity(),
				);
				return cachedRedirect(url, cacheScope);
			}

			const readPlaylist = (key: string) =>
				bucket.getObject(key).pipe(
					Effect.flatMap(
						Option.match({
							onNone: () => Effect.fail(new HttpApiError.NotFound()),
							onSome: (text) => Effect.succeed({ key, text }),
						}),
					),
				);

			const masterKey =
				video.source.type === "MediaConvert"
					? `${video.ownerId}/${video.id}/output/video_recording_000.m3u8`
					: `${video.ownerId}/${video.id}/combined-source/stream.m3u8`;

			if (urlParams.videoType === "rendition") {
				const file = Option.getOrNull(urlParams.file);
				const key = file?.endsWith(".m3u8")
					? resolvePlaylistUri(masterKey, file)
					: null;
				if (!key) return yield* Effect.fail(new HttpApiError.NotFound());
				const playlist = yield* readPlaylist(key);
				yield* holdDeclaredOverLength(
					video,
					playlist.key,
					() => declaredPlaylistSeconds(playlist.text),
					viewerIsOwner,
				);
				const signed = yield* signLegacyPlaylist(playlist, streamUrlValidity());
				return playlistResponse(signed, cacheScope, acceptEncoding);
			}

			const playlist = yield* readPlaylist(masterKey);
			if (playlist.text.includes("#EXT-X-STREAM-INF")) {
				const firstVariant = playlist.text
					.split("\n")
					.map((line) => line.trim())
					.find(
						(line) => isPlaylistReferenceLine(line) && !/^[a-z]+:/i.test(line),
					);
				const firstVariantKey = firstVariant
					? resolvePlaylistUri(masterKey, firstVariant)
					: null;
				if (!firstVariantKey) {
					return yield* Effect.fail(new HttpApiError.NotFound());
				}
				const firstPlaylist = yield* readPlaylist(firstVariantKey);
				yield* holdDeclaredOverLength(
					video,
					firstVariantKey,
					() => declaredPlaylistSeconds(firstPlaylist.text),
					viewerIsOwner,
				);
				const rewritten = rewriteMasterPlaylistUris(playlist.text, (uri) =>
					uri.endsWith(".m3u8") && safeRelativePlaylistUri(uri)
						? `/api/playlist?videoId=${encodeURIComponent(video.id)}&videoType=rendition&file=${encodeURIComponent(uri)}`
						: null,
				);
				if (!rewritten) {
					return yield* Effect.fail(new HttpApiError.BadRequest());
				}
				return playlistResponse(
					leadWithStartRendition(rewritten),
					cacheScope,
					acceptEncoding,
				);
			}

			yield* holdDeclaredOverLength(
				video,
				playlist.key,
				() => declaredPlaylistSeconds(playlist.text),
				viewerIsOwner,
			);
			const signed = yield* signLegacyPlaylist(playlist, streamUrlValidity());
			return playlistResponse(signed, cacheScope, acceptEncoding);
		}

		if (
			Option.isSome(urlParams.fileType) &&
			urlParams.fileType.value === "transcription"
		) {
			return yield* bucket
				.getObject(`${video.ownerId}/${video.id}/transcription.vtt`)
				.pipe(
					Effect.andThen(
						Option.match({
							onNone: () => Effect.fail(new HttpApiError.NotFound()),
							onSome: (c) =>
								HttpServerResponse.text(c).pipe(
									HttpServerResponse.setHeaders({
										...CACHE_CONTROL_HEADERS,
										"Content-Type": "text/vtt",
									}),
								),
						}),
					),
					Effect.withSpan("fetchTranscription"),
				);
		}

		if (
			Option.isSome(urlParams.fileType) &&
			urlParams.fileType.value === "enhanced-audio"
		) {
			const enhancedAudioKey = `${video.ownerId}/${video.id}/enhanced-audio.mp3`;
			return yield* bucket
				.getSignedObjectUrl(enhancedAudioKey, playbackUrlValidity())
				.pipe(
					Effect.map(HttpServerResponse.redirect),
					Effect.catchTag("StorageError", () =>
						Effect.fail(new HttpApiError.NotFound()),
					),
					Effect.withSpan("fetchEnhancedAudio"),
				);
		}

		yield* Effect.log("Resolving path with custom bucket");

		const videoPrefix = `${video.ownerId}/${video.id}/video/`;
		const audioPrefix = `${video.ownerId}/${video.id}/audio/`;

		return yield* Effect.gen(function* () {
			if (video.source.type === "local") {
				const playlistKey = `${video.ownerId}/${video.id}/combined-source/stream.m3u8`;
				const playlistText =
					(yield* bucket.getObject(playlistKey)).pipe(Option.getOrNull) ?? "";
				yield* holdDeclaredOverLength(
					video,
					playlistKey,
					() => declaredPlaylistSeconds(playlistText),
					viewerIsOwner,
				);

				const lines = playlistText.split("\n");
				const streamValidity = streamUrlValidity();
				const signedLines = yield* Effect.forEach(
					lines,
					(line) =>
						line.endsWith(".ts")
							? bucket.getSignedObjectUrl(
									`${video.ownerId}/${video.id}/combined-source/${line}`,
									streamValidity,
								)
							: Effect.succeed(line),
					{ concurrency: 16 },
				);

				return playlistResponse(
					signedLines.join("\n"),
					cacheScope,
					acceptEncoding,
				);
			} else if (isMp4Source) {
				yield* Effect.log(`Returning path ${mp4Key}`);
				const url = yield* bucket.getSignedObjectUrl(
					mp4Key,
					playbackUrlValidity(),
				);
				return cachedRedirect(url, cacheScope);
			}

			if (urlParams.videoType === "master") {
				const [videoSegment, audioSegment] = yield* Effect.all([
					bucket.listObjects({ prefix: videoPrefix, maxKeys: 1 }),
					bucket.listObjects({ prefix: audioPrefix, maxKeys: 1 }),
				]);

				const videoSegmentKey = videoSegment.Contents?.[0]?.Key;
				if (!videoSegmentKey) {
					return yield* Effect.fail(new HttpApiError.NotFound());
				}

				const videoMetadata = yield* bucket.headObject(videoSegmentKey);
				const audioMetadata =
					audioSegment?.KeyCount && audioSegment.KeyCount > 0
						? audioSegment.Contents?.[0]?.Key
							? yield* bucket.headObject(audioSegment.Contents[0].Key)
							: undefined
						: undefined;

				const generatedPlaylist = generateMasterPlaylist(
					videoMetadata?.Metadata?.resolution ?? "",
					videoMetadata?.Metadata?.bandwidth ?? "",
					`/api/playlist?videoId=${video.id}&videoType=video`,
					audioMetadata
						? `/api/playlist?videoId=${video.id}&videoType=audio`
						: null,
				);

				return playlistResponse(generatedPlaylist, cacheScope, acceptEncoding);
			}

			const prefix =
				urlParams.videoType === "video"
					? videoPrefix
					: urlParams.videoType === "audio"
						? audioPrefix
						: undefined;

			if (!prefix) {
				return yield* Effect.fail(new HttpApiError.NotFound());
			}

			const objects = yield* bucket.listObjects({
				prefix,
				maxKeys: urlParams.thumbnail ? 1 : undefined,
			});

			const streamValidity = streamUrlValidity();
			const chunksUrls = yield* Effect.all(
				(objects.Contents || []).map((object) =>
					Effect.gen(function* () {
						const url = yield* bucket.getSignedObjectUrl(
							object.Key ?? "",
							streamValidity,
						);
						const metadata = yield* bucket.headObject(object.Key ?? "");

						return {
							url: url,
							duration: metadata?.Metadata?.duration ?? "",
							bandwidth: metadata?.Metadata?.bandwidth ?? "",
							resolution: metadata?.Metadata?.resolution ?? "",
							videoCodec: metadata?.Metadata?.videocodec ?? "",
							audioCodec: metadata?.Metadata?.audiocodec ?? "",
						};
					}),
				),
				{ concurrency: 16 },
			);

			const generatedPlaylist = generateM3U8Playlist(chunksUrls);
			yield* holdDeclaredOverLength(
				video,
				prefix,
				() => declaredPlaylistSeconds(generatedPlaylist),
				viewerIsOwner,
			);

			return playlistResponse(generatedPlaylist, cacheScope, acceptEncoding);
		}).pipe(Effect.withSpan("generateUrls"));
	});

const handler = apiToHandler(ApiLive);

export const GET = (r: Request) => handler(r);
export const HEAD = (r: Request) => handler(r);
