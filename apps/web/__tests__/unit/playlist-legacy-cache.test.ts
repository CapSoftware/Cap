import type { HttpApi } from "@effect/platform";
import type { Context, Layer as EffectLayer } from "effect";
import { afterAll, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	manifest: {} as Record<string, unknown>,
	manifestModifiedAt: undefined as Date | undefined,
	storedObjects: [] as string[],
	storedPlaylist: "",
	customBucket: true,
	source: { type: "desktopSegments" } as {
		type: string;
		outputKey?: string;
	},
	headFails: false,
	listMode: "stored" as
		| "stored"
		| "emptyTruncated"
		| "repeatedToken"
		| "outsidePrefix"
		| "singleKeyPages",
	head: vi.fn(),
	sign: vi.fn(),
	list: vi.fn(),
	run: 0,
	dispose: async () => {},
}));

vi.mock("@cap/env", () => ({
	serverEnv: () => ({ WEB_URL: "https://cap.so" }),
	buildEnv: { NEXT_PUBLIC_WEB_URL: "https://cap.so" },
	NODE_ENV: "test",
}));

vi.mock("@cap/web-backend", async (importOriginal) => {
	const actual = await importOriginal<typeof import("@cap/web-backend")>();
	const { Context, Effect, Option } = await import("effect");
	const { Storage: StorageDomain } = await import("@cap/web-domain");
	const bucket = {
		provider: "s3",
		getObject: (key: string) =>
			Effect.sync(() => {
				if (key.endsWith("/segments/manifest.json"))
					return Option.some(JSON.stringify(mocks.manifest));
				if (key.endsWith("/combined-source/stream.m3u8"))
					return mocks.storedPlaylist
						? Option.some(mocks.storedPlaylist)
						: Option.none();
				return Option.none();
			}),
		getSignedObjectUrl: (key: string) =>
			Effect.sync(() => {
				mocks.sign(key);
				return `https://media.example.com/${key}`;
			}),
		headObject: (key: string) =>
			Effect.suspend(() => {
				mocks.head(key);
				return mocks.headFails
					? Effect.fail(
							new StorageDomain.StorageError({ cause: "head failed" }),
						)
					: Effect.succeed({
							ContentLength: 100,
							Metadata: {
								duration: "3.000",
								bandwidth: "1000000",
								resolution: "1280x720",
								videocodec: "h264",
								audiocodec: "aac",
							},
						});
			}),
		listObjects: ({
			prefix,
			maxKeys,
			continuationToken,
		}: {
			prefix?: string;
			maxKeys?: number;
			continuationToken?: string;
		}) =>
			Effect.sync(
				(): {
					Contents: { Key: string; Size?: number; LastModified?: Date }[];
					IsTruncated: boolean;
					NextContinuationToken?: string;
					KeyCount: number;
				} => {
					mocks.list({ prefix, maxKeys, continuationToken });
					if (prefix?.endsWith("/segments/manifest.json")) {
						return {
							Contents: [
								{ Key: prefix, LastModified: mocks.manifestModifiedAt },
							],
							IsTruncated: false,
							KeyCount: 1,
						};
					}
					if (mocks.listMode === "emptyTruncated") {
						return {
							Contents: [],
							IsTruncated: true,
							NextContinuationToken: "next",
							KeyCount: 0,
						};
					}
					if (mocks.listMode === "repeatedToken") {
						return {
							Contents: [{ Key: `${prefix ?? ""}seg-0.ts`, Size: 100 }],
							IsTruncated: true,
							NextContinuationToken: "repeat",
							KeyCount: 1,
						};
					}
					if (mocks.listMode === "outsidePrefix") {
						return {
							Contents: [{ Key: "owner/recording/audio/seg-0.ts", Size: 100 }],
							IsTruncated: false,
							KeyCount: 1,
						};
					}
					if (mocks.listMode === "singleKeyPages") {
						const index = continuationToken ? Number(continuationToken) + 1 : 0;
						return {
							Contents: [{ Key: `${prefix ?? ""}seg-${index}.ts`, Size: 100 }],
							IsTruncated: true,
							NextContinuationToken: String(index + 1),
							KeyCount: 1,
						};
					}
					const matching = mocks.storedObjects.filter(
						(storedKey) => !prefix || storedKey.startsWith(prefix),
					);
					const limit = maxKeys ?? 1000;
					const start = continuationToken ? Number(continuationToken) : 0;
					const page = matching.slice(start, start + limit);
					const next = start + page.length;
					const truncated = next < matching.length;
					return {
						Contents: page.map((pageKey) => ({
							Key: pageKey,
							Size: 100,
						})),
						IsTruncated: truncated,
						NextContinuationToken: truncated ? String(next) : undefined,
						KeyCount: page.length,
					};
				},
			),
	};
	return {
		...actual,
		provideOptionalAuth: <A, E, R>(
			effect: import("effect").Effect.Effect<A, E, R>,
		) => effect,
		Storage: Object.assign(
			Context.GenericTag("PlaylistLegacyPaginationStorage"),
			{
				getAccessForVideo: () =>
					Effect.succeed([
						bucket,
						mocks.customBucket ? Option.some({}) : Option.none(),
					] as const),
			},
		),
		Videos: Object.assign(
			Context.GenericTag("PlaylistLegacyPaginationVideos"),
			{
				testService: {
					getByIdForViewing: () =>
						Effect.succeed(
							Option.some([
								{
									id: "recording",
									ownerId: "owner",
									source: mocks.source,
								},
							]),
						),
				},
			},
		),
	};
});

vi.mock("@/lib/server", async () => {
	const { Storage, Videos } = await import("@cap/web-backend");
	const { HttpApiBuilder, HttpServer } = await import("@effect/platform");
	const { Layer } = await import("effect");
	return {
		apiToHandler: (
			api: EffectLayer.Layer<
				HttpApi.Api,
				never,
				| Context.Tag.Identifier<typeof Storage>
				| Context.Tag.Identifier<typeof Videos>
			>,
		) => {
			const videos = Videos as unknown as {
				testService: Context.Tag.Service<typeof Videos>;
			};
			const handler = api.pipe(
				Layer.provideMerge(
					Layer.succeed(Storage, {} as Context.Tag.Service<typeof Storage>),
				),
				Layer.provideMerge(Layer.succeed(Videos, videos.testService)),
				Layer.merge(HttpServer.layerContext),
				HttpApiBuilder.toWebHandler,
			);
			mocks.dispose = handler.dispose;
			return handler.handler;
		},
	};
});

vi.mock("@/lib/shareable-link-quota", () => ({
	isVideoLockedByShareableLinkLimit: async () => false,
}));

import { GET } from "@/app/api/playlist/route";

const NO_STORE_CACHE_CONTROL =
	"no-store, no-cache, must-revalidate, proxy-revalidate";

const request = (type = "video", suffix = "") =>
	GET(
		new Request(
			`https://cap.so/api/playlist?videoId=recording&videoType=${type}${suffix}`,
		),
	);

const freshLegacyKeys = (count: number, segmentPrefix = "video") => {
	mocks.run += 1;
	const keys = Array.from(
		{ length: count },
		(_, index) =>
			`owner/recording/${segmentPrefix}/run${mocks.run}-seg-${index}.ts`,
	);
	mocks.storedObjects = keys;
	return keys;
};

describe("legacy playlist pagination", () => {
	beforeEach(() => {
		mocks.manifest = {
			version: 2,
			video_init_uploaded: true,
			audio_init_uploaded: true,
			video_segments: [1, 2],
			audio_segments: [1, 2],
			is_complete: true,
		};
		mocks.manifestModifiedAt = undefined;
		mocks.storedObjects = [];
		mocks.storedPlaylist = "";
		mocks.customBucket = true;
		mocks.source = { type: "desktopSegments" };
		mocks.listMode = "stored";
		mocks.headFails = false;
		mocks.head.mockClear();
		mocks.sign.mockClear();
		mocks.list.mockClear();
	});
	afterAll(() => mocks.dispose());

	it("pages a 2400-object legacy prefix and HEADs every entry on each request", async () => {
		const keys = freshLegacyKeys(2400);
		const first = await request("video");
		expect(first.status).toBe(200);
		expect(first.headers.get("Cache-Control")).toBe(NO_STORE_CACHE_CONTROL);
		const firstText = await first.text();
		expect(firstText.match(/#EXTINF/g)).toHaveLength(2400);
		expect(firstText).toContain(keys[2399]);
		const headAfterFirst = mocks.head.mock.calls.length;
		const listAfterFirst = mocks.list.mock.calls.length;
		const second = await request("video");
		expect(second.status).toBe(200);
		expect(await second.text()).toEqual(firstText);
		expect(headAfterFirst).toBe(2400);
		expect(mocks.head.mock.calls.length).toBe(4800);
		expect(listAfterFirst).toBe(3);
		expect(mocks.list.mock.calls.length).toBe(6);
	});

	it("fails a legacy prefix over 10000 objects with BadRequest before signing or heading", async () => {
		freshLegacyKeys(10001);
		const response = await request("video");
		expect(response.status).toBe(400);
		expect(mocks.head).not.toHaveBeenCalled();
		expect(mocks.sign).not.toHaveBeenCalled();
	});

	it("fails a legacy listing that returns empty truncated pages", async () => {
		mocks.listMode = "emptyTruncated";
		const response = await request("video");
		expect(response.status).toBe(400);
		expect(mocks.list.mock.calls.length).toBe(1);
		expect(mocks.head).not.toHaveBeenCalled();
		expect(mocks.sign).not.toHaveBeenCalled();
	});

	it("fails a legacy listing that repeats a continuation token", async () => {
		mocks.listMode = "repeatedToken";
		const response = await request("video");
		expect(response.status).toBe(400);
		expect(mocks.list.mock.calls.length).toBe(2);
		expect(mocks.head).not.toHaveBeenCalled();
		expect(mocks.sign).not.toHaveBeenCalled();
	});

	it("fails a legacy listing containing a key outside the prefix", async () => {
		mocks.listMode = "outsidePrefix";
		const response = await request("video");
		expect(response.status).toBe(400);
		expect(mocks.list.mock.calls.length).toBe(1);
		expect(mocks.head).not.toHaveBeenCalled();
		expect(mocks.sign).not.toHaveBeenCalled();
	});

	it("fails a legacy listing that needs more than 100 pages", async () => {
		mocks.listMode = "singleKeyPages";
		const response = await request("video");
		expect(response.status).toBe(400);
		expect(mocks.list.mock.calls.length).toBe(100);
		expect(mocks.head).not.toHaveBeenCalled();
		expect(mocks.sign).not.toHaveBeenCalled();
	});

	it("propagates a HEAD failure and recovers on the next request", async () => {
		freshLegacyKeys(3);
		mocks.headFails = true;
		expect((await request("video")).status).toBe(500);
		mocks.headFails = false;
		const response = await request("video");
		expect(response.status).toBe(200);
		expect(await response.text()).toContain("#EXTINF:3.000");
	});
});

describe("playlist no-store headers", () => {
	beforeEach(() => {
		mocks.manifest = {
			version: 2,
			video_init_uploaded: true,
			audio_init_uploaded: true,
			video_segments: [1, 2],
			audio_segments: [1, 2],
			is_complete: true,
		};
		mocks.manifestModifiedAt = undefined;
		mocks.storedObjects = [];
		mocks.storedPlaylist = "";
		mocks.customBucket = true;
		mocks.source = { type: "desktopSegments" };
		mocks.listMode = "stored";
		mocks.headFails = false;
		mocks.head.mockClear();
		mocks.sign.mockClear();
		mocks.list.mockClear();
	});
	afterAll(() => mocks.dispose());

	it("serves a complete segments playlist with no-store, like an incomplete one", async () => {
		const complete = await request("segments-video", "");
		expect(complete.status).toBe(200);
		expect(await complete.text()).toContain("#EXT-X-PLAYLIST-TYPE:VOD");
		expect(complete.headers.get("Cache-Control")).toBe(NO_STORE_CACHE_CONTROL);
		mocks.manifest.is_complete = false;
		const incomplete = await request("segments-video", "");
		expect(incomplete.status).toBe(200);
		expect(incomplete.headers.get("Cache-Control")).toBe(
			NO_STORE_CACHE_CONTROL,
		);
	});

	it("serves an abandoned-ended incomplete segments playlist with no-store", async () => {
		mocks.manifest.is_complete = false;
		mocks.manifestModifiedAt = new Date(Date.now() - 31 * 60 * 1000);
		const response = await request("segments-video", "");
		expect(response.status).toBe(200);
		expect(await response.text()).toContain("#EXT-X-ENDLIST");
		expect(response.headers.get("Cache-Control")).toBe(NO_STORE_CACHE_CONTROL);
	});

	it("serves a complete segments master with no-store, like an incomplete one", async () => {
		const complete = await request("segments-master", "");
		expect(complete.status).toBe(200);
		expect(complete.headers.get("Cache-Control")).toBe(NO_STORE_CACHE_CONTROL);
		mocks.manifest.is_complete = false;
		const incomplete = await request("segments-master", "");
		expect(incomplete.status).toBe(200);
		expect(incomplete.headers.get("Cache-Control")).toBe(
			NO_STORE_CACHE_CONTROL,
		);
	});

	it("serves a default-storage stored playlist with no-store", async () => {
		mocks.customBucket = false;
		mocks.storedPlaylist =
			"#EXTM3U\n#EXT-X-VERSION:3\n#EXTINF:3.000,\nseg1.ts\n#EXTINF:3.000,\nseg2.ts\n#EXT-X-ENDLIST\n";
		const response = await request("video");
		expect(response.status).toBe(200);
		expect(response.headers.get("Cache-Control")).toBe(NO_STORE_CACHE_CONTROL);
		const text = await response.text();
		expect(text).toContain("combined-source/seg1.ts");
		expect(text).toContain("combined-source/seg2.ts");
		expect(mocks.sign.mock.calls.length).toBe(2);
	});

	it("serves a local combined-source playlist with no-store and preserves line order", async () => {
		mocks.source = { type: "local" };
		mocks.storedPlaylist =
			"#EXTM3U\n#EXTINF:3.000,\nseg1.ts\n# a comment\nseg2.ts\n";
		const response = await request("video");
		expect(response.status).toBe(200);
		expect(response.headers.get("Cache-Control")).toBe(NO_STORE_CACHE_CONTROL);
		const lines = (await response.text()).split("\n");
		expect(lines[2]).toContain("combined-source/seg1.ts");
		expect(lines[3]).toBe("# a comment");
		expect(lines[4]).toContain("combined-source/seg2.ts");
	});

	it("serves a legacy master playlist derived from first-segment metadata with no-store", async () => {
		const videoKeys = freshLegacyKeys(1, "video");
		const audioKeys = freshLegacyKeys(1, "audio");
		mocks.storedObjects = [...videoKeys, ...audioKeys];
		const response = await request("master");
		expect(response.status).toBe(200);
		expect(response.headers.get("Cache-Control")).toBe(NO_STORE_CACHE_CONTROL);
		const text = await response.text();
		expect(text).toContain("RESOLUTION=1280x720");
		expect(text).toContain("videoType=video");
		expect(text).toContain("videoType=audio");
	});
});
