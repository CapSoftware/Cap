import { createHash } from "node:crypto";
import { createServer, type IncomingMessage } from "node:http";
import type { AddressInfo } from "node:net";
import * as Db from "@cap/database/schema";
import { AwsCredentials } from "@cap/web-backend/src/Aws";
import { Database, type DbClient } from "@cap/web-backend/src/Database";
import { OrganisationsRepo } from "@cap/web-backend/src/Organisations/OrganisationsRepo";
import { S3Buckets } from "@cap/web-backend/src/S3Buckets";
import { S3BucketsRepo } from "@cap/web-backend/src/S3Buckets/S3BucketsRepo";
import { SpacesRepo } from "@cap/web-backend/src/Spaces/SpacesRepo";
import { Storage } from "@cap/web-backend/src/Storage";
import { StorageRepo } from "@cap/web-backend/src/Storage/StorageRepo";
import { Tinybird } from "@cap/web-backend/src/Tinybird";
import { Videos } from "@cap/web-backend/src/Videos";
import {
	cleanupUncertainCopy,
	forEachBoundedFailFast,
	getVideoDuplicateConcurrency,
	planVideoDuplicate,
	VIDEO_DUPLICATE_S3_CONCURRENCY,
} from "@cap/web-backend/src/Videos/duplicate";
import { VideosPolicy } from "@cap/web-backend/src/Videos/VideosPolicy";
import { VideosRepo } from "@cap/web-backend/src/Videos/VideosRepo";
import {
	CurrentUser,
	type ImageUpload,
	Organisation,
	User,
	Video,
} from "@cap/web-domain";
import type { SQL } from "drizzle-orm";
import { MySqlDialect } from "drizzle-orm/mysql-core";
import {
	Cause,
	ConfigProvider,
	Effect,
	Exit,
	Fiber,
	Layer,
	Logger,
	ManagedRuntime,
	Option,
	Schema,
} from "effect";
import { afterEach, describe, expect, it } from "vitest";

const BUCKET_NAME = "test-bucket";
const OWNER_ID = User.UserId.make("owner-parallel");
const ORG_ID = Organisation.OrganisationId.make("org-parallel");
const CURRENT_USER = {
	id: OWNER_ID,
	email: "owner@example.test",
	activeOrganizationId: ORG_ID,
	iconUrlOrKey: Option.none<ImageUpload.ImageUrlOrKey>(),
};

type StoredObject = {
	body: Buffer;
	contentType: string;
	eTag: string;
	lastModified: string;
	metadata: Record<string, string>;
};

type ServerEvent =
	| { type: "list"; token?: string; count: number }
	| { type: "head"; key: string }
	| { type: "copy-start"; sourceKey: string; destKey: string }
	| { type: "copy-commit"; sourceKey: string; destKey: string }
	| { type: "copy-error"; destKey: string; status: number }
	| { type: "delete"; keys: string[] };

type LocalS3Options = {
	serverMaxKeys?: number;
	omitListETag?: boolean;
	onListComplete?: (objects: Map<string, StoredObject>) => void;
	onCopyRequest?: (context: {
		sourceKey: string;
		destKey: string;
		copyIndex: number;
		inFlightCopies: number;
		clientAborted: Promise<void>;
	}) => Promise<
		| {
				failStatus?: number;
				onResponseFinished?: () => void;
		  }
		| undefined
	>;
};

const escapeXml = (value: string) =>
	value
		.replaceAll("&", "&amp;")
		.replaceAll("<", "&lt;")
		.replaceAll(">", "&gt;")
		.replaceAll('"', "&quot;")
		.replaceAll("'", "&apos;");

const unescapeXml = (value: string) =>
	value
		.replaceAll("&apos;", "'")
		.replaceAll("&quot;", '"')
		.replaceAll("&gt;", ">")
		.replaceAll("&lt;", "<")
		.replaceAll("&amp;", "&");

const computeETag = (body: Buffer) =>
	`"${createHash("md5").update(body).digest("hex")}"`;

const sha256 = (body: Buffer) =>
	createHash("sha256").update(body).digest("hex");

const readRequestBody = (request: IncomingMessage) =>
	new Promise<Buffer>((resolve, reject) => {
		const chunks: Buffer[] = [];
		request.on("data", (chunk: Buffer | string) => {
			chunks.push(typeof chunk === "string" ? Buffer.from(chunk) : chunk);
		});
		request.on("end", () => resolve(Buffer.concat(chunks)));
		request.on("error", reject);
	});

const decodePathKey = (pathname: string) => {
	const bucketPrefix = `/${BUCKET_NAME}/`;
	if (!pathname.startsWith(bucketPrefix)) return null;
	return pathname
		.slice(bucketPrefix.length)
		.split("/")
		.map((segment) => decodeURIComponent(segment))
		.join("/");
};

const decodeCopySourceKey = (rawHeader: string) => {
	const normalized = rawHeader.startsWith("/") ? rawHeader.slice(1) : rawHeader;
	const bucketPrefix = `${BUCKET_NAME}/`;
	if (!normalized.startsWith(bucketPrefix)) return null;
	return normalized
		.slice(bucketPrefix.length)
		.split("/")
		.map((segment) => decodeURIComponent(segment))
		.join("/");
};

const extractDeleteKeys = (xml: string) => {
	const keys: string[] = [];
	const regex = /<Key>([\s\S]*?)<\/Key>/g;
	for (const match of xml.matchAll(regex)) {
		if (match[1] !== undefined) keys.push(unescapeXml(match[1]));
	}
	return keys;
};

async function startLocalS3Server(
	initialObjects: ReadonlyArray<{
		key: string;
		body: Buffer | string;
		contentType?: string;
		metadata?: Record<string, string>;
	}>,
	options: LocalS3Options = {},
) {
	const objects = new Map<string, StoredObject>();
	for (const entry of initialObjects) {
		const body =
			typeof entry.body === "string" ? Buffer.from(entry.body) : entry.body;
		objects.set(entry.key, {
			body,
			contentType: entry.contentType ?? "application/octet-stream",
			eTag: computeETag(body),
			lastModified: "2026-12-21T00:00:00.000Z",
			metadata: { ...(entry.metadata ?? {}) },
		});
	}

	let inFlightRequests = 0;
	let peakInFlightRequests = 0;
	let inFlightCopies = 0;
	let peakInFlightCopies = 0;
	let copySequence = 0;
	const counts = { list: 0, head: 0, copy: 0, delete: 0 };
	const events: ServerEvent[] = [];

	const server = createServer((request, response) => {
		inFlightRequests += 1;
		peakInFlightRequests = Math.max(peakInFlightRequests, inFlightRequests);
		let released = false;
		const releaseRequest = () => {
			if (released) return;
			released = true;
			inFlightRequests -= 1;
		};
		response.once("finish", releaseRequest);
		response.once("close", releaseRequest);

		void (async () => {
			try {
				const url = new URL(request.url ?? "/", "http://127.0.0.1");
				const body = await readRequestBody(request);
				const isBucketRoot =
					url.pathname === `/${BUCKET_NAME}` ||
					url.pathname === `/${BUCKET_NAME}/`;

				if (
					request.method === "GET" &&
					isBucketRoot &&
					url.searchParams.get("list-type") === "2"
				) {
					counts.list += 1;
					const prefix = url.searchParams.get("prefix") ?? "";
					const token = url.searchParams.get("continuation-token") ?? undefined;
					const requestedMax = Number(url.searchParams.get("max-keys") ?? 1000);
					const maxKeys = Math.min(
						Number.isFinite(requestedMax) && requestedMax > 0
							? requestedMax
							: 1000,
						options.serverMaxKeys ?? 1000,
					);
					const matchingKeys = [...objects.keys()]
						.filter(
							(key) =>
								key.startsWith(prefix) && (token === undefined || key > token),
						)
						.sort();
					const pageKeys = matchingKeys.slice(0, maxKeys);
					const isTruncated = matchingKeys.length > pageKeys.length;
					const nextToken = isTruncated ? pageKeys.at(-1) : undefined;
					events.push({ type: "list", token, count: pageKeys.length });
					const contentsXml = pageKeys
						.map((key) => {
							const obj = objects.get(key);
							if (!obj) return "";
							const eTagXml = options.omitListETag
								? ""
								: `<ETag>${escapeXml(obj.eTag)}</ETag>`;
							return `<Contents><Key>${escapeXml(key)}</Key><LastModified>${obj.lastModified}</LastModified>${eTagXml}<Size>${obj.body.byteLength}</Size></Contents>`;
						})
						.join("");
					const xml = `<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>${BUCKET_NAME}</Name><Prefix>${escapeXml(prefix)}</Prefix><KeyCount>${pageKeys.length}</KeyCount><MaxKeys>${maxKeys}</MaxKeys><IsTruncated>${isTruncated}</IsTruncated>${nextToken ? `<NextContinuationToken>${escapeXml(nextToken)}</NextContinuationToken>` : ""}${contentsXml}</ListBucketResult>`;
					if (!isTruncated) options.onListComplete?.(objects);
					response.writeHead(200, { "Content-Type": "application/xml" });
					response.end(xml);
					return;
				}

				if (
					request.method === "POST" &&
					isBucketRoot &&
					url.searchParams.has("delete")
				) {
					counts.delete += 1;
					const keys = extractDeleteKeys(body.toString("utf8"));
					events.push({ type: "delete", keys });
					for (const key of keys) {
						objects.delete(key);
					}
					const deletedXml = keys
						.map((key) => `<Deleted><Key>${escapeXml(key)}</Key></Deleted>`)
						.join("");
					const xml = `<?xml version="1.0" encoding="UTF-8"?><DeleteResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">${deletedXml}</DeleteResult>`;
					response.writeHead(200, { "Content-Type": "application/xml" });
					response.end(xml);
					return;
				}

				const key = decodePathKey(url.pathname);
				if (!key) {
					response.writeHead(404, { "Content-Type": "application/xml" });
					response.end(
						`<?xml version="1.0" encoding="UTF-8"?><Error><Code>NoSuchBucket</Code><Message>Bucket not found</Message></Error>`,
					);
					return;
				}

				if (request.method === "HEAD") {
					counts.head += 1;
					events.push({ type: "head", key });
					const obj = objects.get(key);
					if (!obj) {
						response.writeHead(404);
						response.end();
						return;
					}
					const headers: Record<string, string> = {
						"Content-Length": String(obj.body.byteLength),
						"Content-Type": obj.contentType,
						ETag: obj.eTag,
					};
					for (const [metaKey, metaValue] of Object.entries(obj.metadata)) {
						headers[`x-amz-meta-${metaKey}`] = metaValue;
					}
					response.writeHead(200, headers);
					response.end();
					return;
				}

				const copySourceHeader = request.headers["x-amz-copy-source"];
				if (request.method === "PUT" && typeof copySourceHeader === "string") {
					const sourceKey = decodeCopySourceKey(copySourceHeader);
					counts.copy += 1;
					copySequence += 1;
					const copyIndex = copySequence;
					inFlightCopies += 1;
					peakInFlightCopies = Math.max(peakInFlightCopies, inFlightCopies);
					events.push({
						type: "copy-start",
						sourceKey: sourceKey ?? copySourceHeader,
						destKey: key,
					});
					const clientAborted = new Promise<void>((resolve) => {
						response.once("close", () => {
							if (!response.writableEnded) resolve();
						});
					});
					try {
						const decision = await options.onCopyRequest?.({
							sourceKey: sourceKey ?? copySourceHeader,
							destKey: key,
							copyIndex,
							inFlightCopies,
							clientAborted,
						});
						if (decision?.failStatus) {
							events.push({
								type: "copy-error",
								destKey: key,
								status: decision.failStatus,
							});
							if (decision.onResponseFinished) {
								response.once("finish", decision.onResponseFinished);
							}
							const code =
								decision.failStatus === 403 ? "AccessDenied" : "InternalError";
							response.writeHead(decision.failStatus, {
								"Content-Type": "application/xml",
							});
							response.end(
								`<?xml version="1.0" encoding="UTF-8"?><Error><Code>${code}</Code><Message>Injected failure</Message></Error>`,
							);
							return;
						}
						const sourceObj = sourceKey ? objects.get(sourceKey) : undefined;
						if (!sourceObj || !sourceKey) {
							events.push({ type: "copy-error", destKey: key, status: 404 });
							response.writeHead(404, { "Content-Type": "application/xml" });
							response.end(
								`<?xml version="1.0" encoding="UTF-8"?><Error><Code>NoSuchKey</Code><Message>Source object not found</Message></Error>`,
							);
							return;
						}
						const ifMatch = request.headers["x-amz-copy-source-if-match"];
						if (typeof ifMatch === "string" && ifMatch !== sourceObj.eTag) {
							events.push({ type: "copy-error", destKey: key, status: 412 });
							response.writeHead(412, { "Content-Type": "application/xml" });
							response.end(
								`<?xml version="1.0" encoding="UTF-8"?><Error><Code>PreconditionFailed</Code><Message>CopySourceIfMatch did not match</Message></Error>`,
							);
							return;
						}
						const copiedBody = Buffer.from(sourceObj.body);
						const copiedETag = computeETag(copiedBody);
						objects.set(key, {
							body: copiedBody,
							contentType: sourceObj.contentType,
							eTag: copiedETag,
							lastModified: "2026-12-21T00:00:01.000Z",
							metadata: { ...sourceObj.metadata },
						});
						events.push({
							type: "copy-commit",
							sourceKey,
							destKey: key,
						});
						if (decision?.onResponseFinished) {
							response.once("finish", decision.onResponseFinished);
						}
						response.writeHead(200, { "Content-Type": "application/xml" });
						response.end(
							`<?xml version="1.0" encoding="UTF-8"?><CopyObjectResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><ETag>${escapeXml(copiedETag)}</ETag><LastModified>2026-12-21T00:00:01.000Z</LastModified></CopyObjectResult>`,
						);
						return;
					} finally {
						inFlightCopies -= 1;
					}
				}

				response.writeHead(400, { "Content-Type": "application/xml" });
				response.end(
					`<?xml version="1.0" encoding="UTF-8"?><Error><Code>InvalidRequest</Code><Message>Unsupported operation</Message></Error>`,
				);
			} catch (error) {
				response.writeHead(500, { "Content-Type": "application/xml" });
				response.end(
					`<?xml version="1.0" encoding="UTF-8"?><Error><Code>InternalError</Code><Message>${escapeXml(String(error))}</Message></Error>`,
				);
			}
		})();
	});

	await new Promise<void>((resolve) => {
		server.listen(0, "127.0.0.1", resolve);
	});
	const { port } = server.address() as AddressInfo;

	return {
		server,
		endpoint: `http://127.0.0.1:${port}`,
		objects,
		counts,
		events,
		getPeakInFlightCopies: () => peakInFlightCopies,
		getPeakInFlightRequests: () => peakInFlightRequests,
		close: () =>
			new Promise<void>((resolve, reject) => {
				server.close((error) => (error ? reject(error) : resolve()));
			}),
	};
}

function makeInMemoryDatabaseLayer(
	sourceVideo: Video.Video,
	options?: {
		password?: string | null;
		isScreenshot?: boolean;
		settings?: Record<string, unknown> | null;
	},
) {
	const encoded = Schema.encodeSync(Video.Video)(sourceVideo);
	const rows = new Map<string, Record<string, unknown>>([
		[
			sourceVideo.id,
			{
				...encoded,
				bucket: encoded.bucketId,
				createdAt: sourceVideo.createdAt,
				updatedAt: sourceVideo.updatedAt,
				password: options?.password ?? null,
				isScreenshot: options?.isScreenshot ?? false,
				settings: options?.settings ?? null,
			},
		],
	]);

	const idFrom = (condition: SQL) => {
		const id = new MySqlDialect().sqlToQuery(condition).params[0];
		if (typeof id !== "string") throw new Error("Missing video id parameter");
		return id;
	};

	const readTable = (table: unknown, condition: SQL) => {
		if (table === Db.videos) {
			const row = rows.get(idFrom(condition));
			return row ? [structuredClone(row)] : [];
		}
		return [];
	};

	const fakeClient = {
		select: () => ({
			from: (table: unknown) => ({
				where: async (condition: SQL) => readTable(table, condition),
			}),
		}),
		transaction: async <T>(
			run: (tx: {
				insert: (table: unknown) => {
					values: (
						values: Record<string, unknown>[],
					) => Promise<Array<{ affectedRows: number }>>;
				};
			}) => Promise<T>,
		) => {
			const pending: Array<Record<string, unknown>> = [];
			const result = await run({
				insert: (table: unknown) => ({
					values: async (values: Record<string, unknown>[]) => {
						if (table === Db.videos) {
							for (const value of values) {
								pending.push(structuredClone(value));
							}
						}
						return [{ affectedRows: values.length }];
					},
				}),
			});
			for (const row of pending) {
				if (typeof row.id === "string") {
					rows.set(row.id, {
						...row,
						createdAt: new Date("2026-12-21T00:00:02.000Z"),
						updatedAt: new Date("2026-12-21T00:00:02.000Z"),
					});
				}
			}
			return result;
		},
	};

	const databaseLayer = Layer.succeed(
		Database,
		Database.make({
			use: <T>(cb: (client: DbClient) => Promise<T>) =>
				Effect.promise(() => cb(fakeClient as unknown as DbClient)),
		}),
	);

	return { rows, databaseLayer };
}

function buildVideosLayer(
	endpoint: string,
	databaseLayer: Layer.Layer<Database>,
) {
	const configLayer = Layer.setConfigProvider(
		ConfigProvider.fromMap(
			new Map([
				["CAP_AWS_ENDPOINT", endpoint],
				["CAP_AWS_REGION", "us-east-1"],
				["CAP_AWS_BUCKET", BUCKET_NAME],
				["S3_PATH_STYLE", "true"],
			]),
		),
	);

	const awsCredentialsLayer = Layer.succeed(
		AwsCredentials,
		AwsCredentials.make({
			credentials: {
				accessKeyId: "test-access-key",
				secretAccessKey: "test-secret-key",
			},
		}),
	);

	const tinybirdLayer = Layer.succeed(
		Tinybird,
		Tinybird.make({
			enabled: false,
			appendEvents: () => Effect.void,
			queryPipe: () => Effect.succeed({ data: [] }),
			querySql: () => Effect.succeed({ data: [] }),
			deleteData: () => Effect.void,
		}),
	);

	const reposLayer = Layer.mergeAll(
		VideosRepo.DefaultWithoutDependencies,
		OrganisationsRepo.DefaultWithoutDependencies,
		SpacesRepo.DefaultWithoutDependencies,
		S3BucketsRepo.DefaultWithoutDependencies,
		StorageRepo.DefaultWithoutDependencies,
	).pipe(Layer.provide(databaseLayer));

	const policyLayer = VideosPolicy.DefaultWithoutDependencies.pipe(
		Layer.provide(Layer.mergeAll(databaseLayer, reposLayer)),
	);

	const s3BucketsLayer = S3Buckets.DefaultWithoutDependencies.pipe(
		Layer.provide(
			Layer.mergeAll(
				databaseLayer,
				reposLayer,
				awsCredentialsLayer,
				configLayer,
			),
		),
	);

	const storageLayer = Storage.DefaultWithoutDependencies.pipe(
		Layer.provide(Layer.mergeAll(reposLayer, s3BucketsLayer)),
	);

	return Videos.DefaultWithoutDependencies.pipe(
		Layer.provide(
			Layer.mergeAll(
				databaseLayer,
				reposLayer,
				policyLayer,
				storageLayer,
				tinybirdLayer,
			),
		),
	);
}

function makeHlsVideo(videoId: Video.VideoId) {
	return Video.Video.make({
		id: videoId,
		ownerId: OWNER_ID,
		orgId: ORG_ID,
		name: "HLS ABR Recording",
		public: true,
		source: { type: "MediaConvert" },
		metadata: Option.some({
			sourceName: "Studio Display",
			customCreatedAt: "2025-01-01T00:00:00.000Z",
			desktopRecordingUpload: { version: 1 },
		}),
		bucketId: Option.none(),
		storageIntegrationId: Option.none(),
		folderId: Option.none(),
		transcriptionStatus: Option.some("COMPLETE" as const),
		width: Option.some(1920),
		height: Option.some(1080),
		duration: Option.some(120),
		createdAt: new Date("2026-01-01T00:00:00.000Z"),
		updatedAt: new Date("2026-01-01T00:00:00.000Z"),
	});
}

function buildHlsObjectFixtures(videoId: Video.VideoId, segmentCount: number) {
	const prefix = `${OWNER_ID}/${videoId}/`;
	const fixtures: Array<{
		key: string;
		body: Buffer;
		contentType: string;
		metadata: Record<string, string>;
	}> = [
		{
			key: `${prefix}master.m3u8`,
			body: Buffer.from(
				"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=4500000\n1080p/media.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2000000\n720p/media.m3u8\n",
			),
			contentType: "application/vnd.apple.mpegurl",
			metadata: { role: "master-playlist" },
		},
		{
			key: `${prefix}1080p/media.m3u8`,
			body: Buffer.from("#EXTM3U\n#EXT-X-TARGETDURATION:4\ninit.mp4\n"),
			contentType: "application/vnd.apple.mpegurl",
			metadata: { rendition: "1080p" },
		},
		{
			key: `${prefix}1080p/init.mp4`,
			body: Buffer.from("ftypmp42-1080p-init-header-payload"),
			contentType: "video/mp4",
			metadata: { rendition: "1080p", part: "init" },
		},
		{
			key: `${prefix}720p/media.m3u8`,
			body: Buffer.from("#EXTM3U\n#EXT-X-TARGETDURATION:4\ninit.mp4\n"),
			contentType: "application/vnd.apple.mpegurl",
			metadata: { rendition: "720p" },
		},
		{
			key: `${prefix}720p/init.mp4`,
			body: Buffer.from("ftypmp42-720p-init-header-payload"),
			contentType: "video/mp4",
			metadata: { rendition: "720p", part: "init" },
		},
		{
			key: `${prefix}screenshot/screen-capture.jpg`,
			body: Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46]),
			contentType: "image/jpeg",
			metadata: { asset: "thumbnail" },
		},
		{
			key: `${prefix}preview/animated-preview.gif`,
			body: Buffer.from("GIF89a-preview-bytes"),
			contentType: "image/gif",
			metadata: { asset: "preview" },
		},
		{
			key: `${prefix}transcription.vtt`,
			body: Buffer.from("WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHello Cap\n"),
			contentType: "text/vtt",
			metadata: { lang: "en" },
		},
		{
			key: `${prefix}chapter-data.json`,
			body: Buffer.from(
				JSON.stringify({ chapters: [{ start: 0, title: "Intro" }] }),
			),
			contentType: "application/json",
			metadata: { schema: "v1" },
		},
		{
			key: `${prefix}waveform.json`,
			body: Buffer.from(JSON.stringify([0.1, 0.5, 0.9, 0.2])),
			contentType: "application/json",
			metadata: { samples: "4" },
		},
		{
			key: `${prefix}subtitles/Track #1 (EN) + CC 100%?v=2.vtt`,
			body: Buffer.from("WEBVTT\n\nSpecial key payload #1 + 100%\n"),
			contentType: "text/vtt",
			metadata: { track: "special-ascii" },
		},
		{
			key: `${prefix}assets/日本語 file name.png`,
			body: Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
			contentType: "image/png",
			metadata: { encoding: "utf8" },
		},
		{
			key: `${prefix}segments/seg 01+2%20test.m4s`,
			body: Buffer.from("segment-with-literal-percent-20-and-plus"),
			contentType: "video/iso.segment",
			metadata: { literal: "percent20" },
		},
	];

	const half = Math.floor(segmentCount / 2);
	for (let i = 0; i < half; i++) {
		const idx = String(i).padStart(4, "0");
		fixtures.push({
			key: `${prefix}1080p/segment_${idx}.m4s`,
			body: Buffer.from(`1080p-m4s-payload-${idx}-${"x".repeat((i % 17) + 8)}`),
			contentType: "video/iso.segment",
			metadata: { rendition: "1080p", seq: idx },
		});
	}
	for (let i = 0; i < segmentCount - half; i++) {
		const idx = String(i).padStart(4, "0");
		fixtures.push({
			key: `${prefix}720p/segment_${idx}.m4s`,
			body: Buffer.from(`720p-m4s-payload-${idx}-${"y".repeat((i % 13) + 8)}`),
			contentType: "video/iso.segment",
			metadata: { rendition: "720p", seq: idx },
		});
	}

	return fixtures;
}

describe("Videos.duplicate parallel S3 duplication", () => {
	const servers: Array<() => Promise<void>> = [];

	afterEach(async () => {
		for (const close of servers.splice(0)) {
			await close();
		}
	});

	it("produces a 100% identical duplicated object set, payloads, metadata, and DB row across multi-page HLS prefixes and special keys", async () => {
		const videoId = Video.VideoId.make("hls-source-video");
		const sourceVideo = makeHlsVideo(videoId);
		const prefix = `${OWNER_ID}/${videoId}/`;
		const copyableFixtures = buildHlsObjectFixtures(videoId, 110);
		const excludedFixtures: Array<{
			key: string;
			body: Buffer;
			contentType: string;
			metadata: Record<string, string>;
		}> = [
			{
				key: `${prefix}comments/comment-1/voice-note.webm`,
				body: Buffer.from("comment-audio-must-not-copy"),
				contentType: "audio/webm",
				metadata: { excluded: "comment" },
			},
			{
				key: `${prefix}.recording/sources/gen-1/inventory.json`,
				body: Buffer.from('{"internal":true}'),
				contentType: "application/json",
				metadata: { excluded: "internal" },
			},
			{
				key: `${OWNER_ID}/unrelated-video/result.mp4`,
				body: Buffer.from("unrelated-video-bytes"),
				contentType: "video/mp4",
				metadata: { unrelated: "true" },
			},
		];

		const s3 = await startLocalS3Server(
			[...copyableFixtures, ...excludedFixtures],
			{ serverMaxKeys: 35 },
		);
		servers.push(s3.close);

		const { rows, databaseLayer } = makeInMemoryDatabaseLayer(sourceVideo, {
			password: "hls-secret-password",
			isScreenshot: false,
			settings: { disableComments: true, defaultPlaybackSpeed: 1.25 },
		});

		const exit = await Effect.runPromiseExit(
			Effect.flatMap(Videos, (videos) => videos.duplicate(videoId)).pipe(
				Effect.provide(buildVideosLayer(s3.endpoint, databaseLayer)),
				Effect.provideService(CurrentUser, CURRENT_USER),
				Effect.provide(Logger.remove(Logger.defaultLogger)),
			),
		);

		if (Exit.isFailure(exit)) {
			throw new Error(Cause.pretty(exit.cause));
		}
		expect(Exit.isSuccess(exit)).toBe(true);
		const duplicateId = [...rows.keys()].find((id) => id !== videoId);
		expect(duplicateId).toBeDefined();
		if (!duplicateId) throw new Error("Duplicate row missing");
		const newPrefix = `${OWNER_ID}/${duplicateId}/`;

		const plan = planVideoDuplicate(sourceVideo);
		const expectedRelativeEntries = copyableFixtures
			.filter((item) => plan.copiesListedKey(item.key))
			.map((item) => ({
				relKey: item.key.slice(prefix.length),
				digest: sha256(item.body),
				size: item.body.byteLength,
				contentType: item.contentType,
				metadata: item.metadata,
			}))
			.sort((a, b) => a.relKey.localeCompare(b.relKey));

		const actualRelativeEntries = [...s3.objects.entries()]
			.filter(([key]) => key.startsWith(newPrefix))
			.map(([key, obj]) => ({
				relKey: key.slice(newPrefix.length),
				digest: sha256(obj.body),
				size: obj.body.byteLength,
				contentType: obj.contentType,
				metadata: obj.metadata,
			}))
			.sort((a, b) => a.relKey.localeCompare(b.relKey));

		expect(actualRelativeEntries).toEqual(expectedRelativeEntries);
		expect(actualRelativeEntries).toHaveLength(copyableFixtures.length);
		expect(
			s3.objects.has(`${newPrefix}comments/comment-1/voice-note.webm`),
		).toBe(false);
		expect(
			s3.objects.has(`${newPrefix}.recording/sources/gen-1/inventory.json`),
		).toBe(false);
		expect(s3.objects.has(`${OWNER_ID}/unrelated-video/result.mp4`)).toBe(true);

		expect(s3.counts.list).toBe(4);
		expect(s3.counts.copy).toBe(copyableFixtures.length);
		expect(s3.counts.head).toBe(copyableFixtures.length * 2);

		const duplicatedRow = rows.get(duplicateId);
		expect(duplicatedRow).toMatchObject({
			id: duplicateId,
			ownerId: OWNER_ID,
			orgId: ORG_ID,
			name: "HLS ABR Recording",
			password: "hls-secret-password",
			isScreenshot: false,
			settings: { disableComments: true, defaultPlaybackSpeed: 1.25 },
			source: { type: "MediaConvert" },
			metadata: { sourceName: "Studio Display" },
		});
		expect(duplicatedRow?.metadata).not.toHaveProperty("customCreatedAt");
		expect(duplicatedRow?.metadata).not.toHaveProperty(
			"desktopRecordingUpload",
		);
	});

	it("duplicates an empty prefix cleanly without issuing copy or head requests", async () => {
		const videoId = Video.VideoId.make("empty-prefix-video");
		const sourceVideo = makeHlsVideo(videoId);
		const s3 = await startLocalS3Server([
			{
				key: `${OWNER_ID}/different-video/result.mp4`,
				body: "untouched",
				contentType: "video/mp4",
			},
		]);
		servers.push(s3.close);

		const { rows, databaseLayer } = makeInMemoryDatabaseLayer(sourceVideo);
		const exit = await Effect.runPromiseExit(
			Effect.flatMap(Videos, (videos) => videos.duplicate(videoId)).pipe(
				Effect.provide(buildVideosLayer(s3.endpoint, databaseLayer)),
				Effect.provideService(CurrentUser, CURRENT_USER),
				Effect.provide(Logger.remove(Logger.defaultLogger)),
			),
		);

		if (Exit.isFailure(exit)) {
			throw new Error(Cause.pretty(exit.cause));
		}
		expect(Exit.isSuccess(exit)).toBe(true);
		expect(rows.size).toBe(2);
		expect(s3.counts).toEqual({ list: 1, head: 0, copy: 0, delete: 0 });
	});

	it("reaches full bounded concurrency and never exceeds the configured cap", async () => {
		const videoId = Video.VideoId.make("bounded-concurrency-video");
		const sourceVideo = makeHlsVideo(videoId);
		const fixtures = buildHlsObjectFixtures(videoId, 60);
		const barrier = Promise.withResolvers<void>();
		let released = false;

		const s3 = await startLocalS3Server(fixtures, {
			onCopyRequest: async ({ inFlightCopies }) => {
				if (!released) {
					if (inFlightCopies >= VIDEO_DUPLICATE_S3_CONCURRENCY) {
						released = true;
						barrier.resolve();
					} else {
						await barrier.promise;
					}
				}
				return undefined;
			},
		});
		servers.push(s3.close);

		const { rows, databaseLayer } = makeInMemoryDatabaseLayer(sourceVideo);
		const exit = await Effect.runPromiseExit(
			Effect.flatMap(Videos, (videos) => videos.duplicate(videoId)).pipe(
				Effect.provide(buildVideosLayer(s3.endpoint, databaseLayer)),
				Effect.provideService(CurrentUser, CURRENT_USER),
				Effect.provide(Logger.remove(Logger.defaultLogger)),
			),
		);

		if (Exit.isFailure(exit)) {
			throw new Error(Cause.pretty(exit.cause));
		}
		expect(Exit.isSuccess(exit)).toBe(true);
		expect(rows.size).toBe(2);
		expect(s3.getPeakInFlightCopies()).toBe(VIDEO_DUPLICATE_S3_CONCURRENCY);
		expect(s3.getPeakInFlightRequests()).toBeLessThanOrEqual(
			VIDEO_DUPLICATE_S3_CONCURRENCY * 2,
		);
		expect(s3.counts.copy).toBe(fixtures.length);
	});

	it("drains in-flight copies before rollback DeleteObjects on mid-batch failure, leaving zero orphans", async () => {
		const videoId = Video.VideoId.make("rollback-race-video");
		const sourceVideo = makeHlsVideo(videoId);
		const fixtures = buildHlsObjectFixtures(videoId, 60);
		const holdCopies = Promise.withResolvers<void>();

		const s3 = await startLocalS3Server(fixtures, {
			onCopyRequest: async ({ copyIndex }) => {
				if (copyIndex < VIDEO_DUPLICATE_S3_CONCURRENCY) {
					await holdCopies.promise;
					return undefined;
				}
				if (copyIndex === VIDEO_DUPLICATE_S3_CONCURRENCY) {
					return {
						failStatus: 403,
						onResponseFinished: () => {
							setImmediate(() => {
								setImmediate(() => holdCopies.resolve());
							});
						},
					};
				}
				return undefined;
			},
		});
		servers.push(s3.close);

		const { rows, databaseLayer } = makeInMemoryDatabaseLayer(sourceVideo);
		const exit = await Effect.runPromiseExit(
			Effect.flatMap(Videos, (videos) => videos.duplicate(videoId)).pipe(
				Effect.provide(buildVideosLayer(s3.endpoint, databaseLayer)),
				Effect.provideService(CurrentUser, CURRENT_USER),
				Effect.provide(Logger.remove(Logger.defaultLogger)),
			),
		);

		expect(Exit.isFailure(exit)).toBe(true);
		expect([...rows.keys()]).toEqual([videoId]);

		const sourcePrefix = `${OWNER_ID}/${videoId}/`;
		const remainingKeys = [...s3.objects.keys()].sort();
		expect(remainingKeys).toEqual(fixtures.map((item) => item.key).sort());
		expect(remainingKeys.every((key) => key.startsWith(sourcePrefix))).toBe(
			true,
		);

		expect(s3.counts.copy).toBe(VIDEO_DUPLICATE_S3_CONCURRENCY);
		const lastCommitIndex = s3.events.findLastIndex(
			(event) => event.type === "copy-commit",
		);
		const firstDeleteIndex = s3.events.findIndex(
			(event) => event.type === "delete",
		);
		expect(lastCommitIndex).toBeGreaterThan(-1);
		expect(firstDeleteIndex).toBeGreaterThan(lastCommitIndex);
	});

	it("aborts stalled S3 copies when the caller cancels, so the SDK cannot retry them", async () => {
		const videoId = Video.VideoId.make("cancelled-duplicate-video");
		const fixtures = buildHlsObjectFixtures(videoId, 1);
		const allStalled = Promise.withResolvers<void>();
		const aborted: Array<Promise<void>> = [];
		const s3 = await startLocalS3Server(fixtures, {
			onCopyRequest: async ({ clientAborted }) => {
				aborted.push(clientAborted);
				if (aborted.length === fixtures.length) allStalled.resolve();
				await clientAborted;
				return { failStatus: 503 };
			},
		});
		servers.push(s3.close);

		const { rows, databaseLayer } = makeInMemoryDatabaseLayer(
			makeHlsVideo(videoId),
		);
		// Disposing the layers closes the S3 sockets too, so they must outlive the
		// fiber for the closed requests to prove that it aborted them.
		const runtime = ManagedRuntime.make(
			buildVideosLayer(s3.endpoint, databaseLayer),
		);
		let exit: Exit.Exit<unknown, unknown>;
		try {
			const fiber = runtime.runFork(
				Effect.flatMap(Videos, (videos) => videos.duplicate(videoId)).pipe(
					Effect.provideService(CurrentUser, CURRENT_USER),
					Effect.provide(Logger.remove(Logger.defaultLogger)),
				),
			);
			await allStalled.promise;
			exit = await runtime.runPromise(Fiber.interrupt(fiber));
			await Promise.all(aborted);
		} finally {
			await runtime.dispose();
		}

		expect(Exit.isInterrupted(exit)).toBe(true);
		expect(s3.counts.copy).toBe(fixtures.length);
		expect([...rows.keys()]).toEqual([videoId]);
		expect([...s3.objects.keys()].sort()).toEqual(
			fixtures.map((item) => item.key).sort(),
		);
	});

	it("fails cleanly and rolls back when a listed object changes before CopyObject", async () => {
		const videoId = Video.VideoId.make("stale-etag-video");
		const sourceVideo = makeHlsVideo(videoId);
		const fixtures = buildHlsObjectFixtures(videoId, 25);
		const targetMutatedKey = fixtures[10]?.key;
		if (!targetMutatedKey) throw new Error("Missing fixture key");

		const s3 = await startLocalS3Server(fixtures, {
			onListComplete: (objects) => {
				const existing = objects.get(targetMutatedKey);
				if (existing) {
					const updatedBody = Buffer.from("mutated-after-list");
					objects.set(targetMutatedKey, {
						...existing,
						body: updatedBody,
						eTag: computeETag(updatedBody),
					});
				}
			},
		});
		servers.push(s3.close);

		const { rows, databaseLayer } = makeInMemoryDatabaseLayer(sourceVideo);
		const exit = await Effect.runPromiseExit(
			Effect.flatMap(Videos, (videos) => videos.duplicate(videoId)).pipe(
				Effect.provide(buildVideosLayer(s3.endpoint, databaseLayer)),
				Effect.provideService(CurrentUser, CURRENT_USER),
				Effect.provide(Logger.remove(Logger.defaultLogger)),
			),
		);

		expect(Exit.isFailure(exit)).toBe(true);
		expect([...rows.keys()]).toEqual([videoId]);
		expect(
			s3.events.some(
				(event) => event.type === "copy-error" && event.status === 412,
			),
		).toBe(true);
		expect([...s3.objects.keys()].sort()).toEqual(
			fixtures.map((item) => item.key).sort(),
		);
	});

	it("falls back to pre-copy HEAD when ListObjectsV2 omits ETags", async () => {
		const videoId = Video.VideoId.make("missing-etag-video");
		const sourceVideo = makeHlsVideo(videoId);
		const fixtures = buildHlsObjectFixtures(videoId, 10);

		const s3 = await startLocalS3Server(fixtures, { omitListETag: true });
		servers.push(s3.close);

		const { rows, databaseLayer } = makeInMemoryDatabaseLayer(sourceVideo);
		const exit = await Effect.runPromiseExit(
			Effect.flatMap(Videos, (videos) => videos.duplicate(videoId)).pipe(
				Effect.provide(buildVideosLayer(s3.endpoint, databaseLayer)),
				Effect.provideService(CurrentUser, CURRENT_USER),
				Effect.provide(Logger.remove(Logger.defaultLogger)),
			),
		);

		if (Exit.isFailure(exit)) {
			throw new Error(Cause.pretty(exit.cause));
		}
		expect(Exit.isSuccess(exit)).toBe(true);
		const duplicateId = [...rows.keys()].find((id) => id !== videoId);
		expect(duplicateId).toBeDefined();
		expect(s3.counts.copy).toBe(fixtures.length);
		expect(s3.counts.head).toBe(fixtures.length * 3);
	});

	it("duplicates a retained published desktopMP4 with hidden outputs and ancillary files over real S3 HTTP", async () => {
		const videoId = Video.VideoId.make("published-mp4-video");
		const prefix = `${OWNER_ID}/${videoId}/`;
		const outputKey = `${prefix}.recording/outputs/gen-1/attempt-1.mp4`;
		const thumbnailKey = `${prefix}.recording/outputs/gen-1/attempt-1/screenshot.jpg`;
		const previewKey = `${prefix}.recording/outputs/gen-1/attempt-1/preview.gif`;

		const sourceVideo = Video.Video.make({
			...makeHlsVideo(videoId),
			source: {
				type: "desktopMP4",
				outputKey,
				thumbnailKey,
				previewKey,
			},
		});

		const s3 = await startLocalS3Server([
			{
				key: outputKey,
				body: Buffer.from("verified-published-mp4-payload"),
				contentType: "video/mp4",
				metadata: { role: "published-video" },
			},
			{
				key: thumbnailKey,
				body: Buffer.from("verified-thumbnail-payload"),
				contentType: "image/jpeg",
				metadata: { role: "published-thumb" },
			},
			{
				key: previewKey,
				body: Buffer.from("verified-preview-payload"),
				contentType: "image/gif",
				metadata: { role: "published-preview" },
			},
			{
				key: `${prefix}result.mp4`,
				body: Buffer.from("stale-unverified-mp4"),
				contentType: "video/mp4",
			},
			{
				key: `${prefix}segments/video/0001.m4s`,
				body: Buffer.from("legacy-raw-segment-must-not-copy"),
				contentType: "video/iso.segment",
			},
			{
				key: `${prefix}transcription.vtt`,
				body: Buffer.from("WEBVTT\n\nPublished caption\n"),
				contentType: "text/vtt",
				metadata: { lang: "en" },
			},
			{
				key: `${prefix}chapter-data.json`,
				body: Buffer.from('{"chapters":[]}'),
				contentType: "application/json",
			},
			{
				key: `${prefix}comments/c-1/audio.webm`,
				body: Buffer.from("comment-must-not-copy"),
				contentType: "audio/webm",
			},
		]);
		servers.push(s3.close);

		const { rows, databaseLayer } = makeInMemoryDatabaseLayer(sourceVideo);
		const exit = await Effect.runPromiseExit(
			Effect.flatMap(Videos, (videos) => videos.duplicate(videoId)).pipe(
				Effect.provide(buildVideosLayer(s3.endpoint, databaseLayer)),
				Effect.provideService(CurrentUser, CURRENT_USER),
				Effect.provide(Logger.remove(Logger.defaultLogger)),
			),
		);

		if (Exit.isFailure(exit)) {
			throw new Error(Cause.pretty(exit.cause));
		}
		expect(Exit.isSuccess(exit)).toBe(true);

		const duplicateId = [...rows.keys()].find((id) => id !== videoId);
		expect(duplicateId).toBeDefined();
		if (!duplicateId) throw new Error("Duplicate row missing");
		const newPrefix = `${OWNER_ID}/${duplicateId}/`;

		const copiedEntries = [...s3.objects.entries()]
			.filter(([key]) => key.startsWith(newPrefix))
			.map(([key, obj]): [string, string] => [
				key.slice(newPrefix.length),
				obj.body.toString(),
			])
			.sort(([a], [b]) => a.localeCompare(b));

		expect(copiedEntries).toEqual([
			["chapter-data.json", '{"chapters":[]}'],
			["preview/animated-preview.gif", "verified-preview-payload"],
			["result.mp4", "verified-published-mp4-payload"],
			["screenshot/screen-capture.jpg", "verified-thumbnail-payload"],
			["transcription.vtt", "WEBVTT\n\nPublished caption\n"],
		]);
		expect(rows.get(duplicateId)?.source).toEqual({ type: "desktopMP4" });
		const publishedKeyCount = 3;
		const ancillaryKeyCount = 2;
		expect(s3.counts.head).toBe(publishedKeyCount * 3 + ancillaryKeyCount * 2);
		expect(s3.counts.copy).toBe(publishedKeyCount + ancillaryKeyCount);
	});

	it("keeps Google Drive duplication serial and does not let stalled siblings block rollback", async () => {
		expect(getVideoDuplicateConcurrency("googleDrive")).toBe(1);
		expect(getVideoDuplicateConcurrency("s3")).toBe(
			VIDEO_DUPLICATE_S3_CONCURRENCY,
		);

		const stalledStarted = Promise.withResolvers<void>();
		const stalledAborted = Promise.withResolvers<void>();
		const lateCleanedUp = Promise.withResolvers<string>();
		const startedItems: string[] = [];

		const exit = await Effect.runPromiseExit(
			forEachBoundedFailFast(
				["stalled-key", "failing-key", "unstarted-key"],
				2,
				(item) => {
					startedItems.push(item);
					if (item === "stalled-key") {
						return Effect.tryPromise({
							try: (signal) =>
								new Promise<void>((_, reject) => {
									stalledStarted.resolve();
									signal.addEventListener("abort", () => {
										stalledAborted.resolve();
										reject(new Error("aborted"));
									});
								}),
							catch: (cause) => cause as Error,
						});
					}
					if (item === "failing-key") {
						return Effect.promise(() => stalledStarted.promise).pipe(
							Effect.flatMap(() => Effect.fail(new Error("boom"))),
						);
					}
					return Effect.void;
				},
				{
					drainTimeoutMs: 0,
					onLateSettlement: (item) =>
						Effect.sync(() => {
							lateCleanedUp.resolve(item);
						}),
				},
			),
		);

		expect(Exit.isFailure(exit)).toBe(true);
		expect(startedItems).toEqual(["stalled-key", "failing-key"]);
		await stalledAborted.promise;
		await expect(lateCleanedUp.promise).resolves.toBe("stalled-key");
	});

	it("stops waiting at the grace deadline for a sibling that never responds", async () => {
		const stalled = Promise.withResolvers<void>();
		const lateCleanedUp = Promise.withResolvers<string>();
		const exit = await Effect.runPromiseExit(
			forEachBoundedFailFast(
				["stalled-key", "failing-key"],
				2,
				(item) =>
					item === "stalled-key"
						? Effect.sync(() => stalled.resolve()).pipe(
								Effect.zipRight(Effect.never),
							)
						: Effect.promise(() => stalled.promise).pipe(
								Effect.zipRight(Effect.fail(new Error("boom"))),
							),
				{
					drainTimeoutMs: 20,
					onLateSettlement: (item) =>
						Effect.sync(() => lateCleanedUp.resolve(item)),
				},
			),
		);

		expect(Exit.isFailure(exit) && Cause.pretty(exit.cause)).toContain("boom");
		await expect(lateCleanedUp.promise).resolves.toBe("stalled-key");
	});

	it("deletes a copy that storage finishes after the client gave up", async () => {
		const stored = new Set<string>();
		const cleaned = Promise.withResolvers<void>();
		const cleanup = Effect.sync(() => {
			stored.delete("copy");
			cleaned.resolve();
		});
		const exit = await Effect.runPromiseExit(
			Effect.fail(new Error("timed out")).pipe(
				cleanupUncertainCopy(cleanup, 20),
			),
		);
		stored.add("copy");

		expect(Exit.isFailure(exit)).toBe(true);
		await cleaned.promise;
		expect(stored.size).toBe(0);
	});
});
