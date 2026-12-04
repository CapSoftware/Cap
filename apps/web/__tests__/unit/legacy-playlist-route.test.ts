import type { HttpApi } from "@effect/platform";
import type { Context, Layer as EffectLayer } from "effect";
import { afterAll, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	objects: {} as Record<string, string>,
	source: { type: "MediaConvert" } as { type: string; hlsMasterKey?: string },
	decodeVideo: false,
	sign: vi.fn(),
	viewerId: null as string | null,
	overShareLimit: vi.fn(async () => false),
	customBucket: false,
	recordOverLength: vi.fn(async () => false),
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
	const { CurrentUser, Video } = await import("@cap/web-domain");
	const bucket = {
		provider: "s3",
		getObject: (key: string) =>
			Effect.succeed(Option.fromNullable(mocks.objects[key])),
		getSignedObjectUrl: (key: string) =>
			Effect.sync(() => {
				mocks.sign(key);
				return `https://media.example.com/${key}?Signature=s`;
			}),
	};
	return {
		...actual,
		provideOptionalAuth: <A, E, R>(
			effect: import("effect").Effect.Effect<A, E, R>,
		) =>
			mocks.viewerId
				? Effect.provideService(effect, CurrentUser, {
						id: mocks.viewerId,
					} as Context.Tag.Service<typeof CurrentUser>)
				: effect,
		Storage: Object.assign(Context.GenericTag("LegacyPlaylistTestStorage"), {
			getAccessForVideo: () =>
				Effect.succeed([
					bucket,
					mocks.customBucket ? Option.some(bucket) : Option.none(),
				] as const),
		}),
		Videos: Object.assign(Context.GenericTag("LegacyPlaylistTestVideos"), {
			testService: {
				getByIdForViewing: () =>
					Effect.succeed(
						Option.some([
							mocks.decodeVideo
								? Video.Video.decodeSync({
										id: "recording",
										ownerId: "owner",
										orgId: "org",
										name: "Recording",
										public: true,
										source: mocks.source,
										metadata: null,
										bucketId: null,
										storageIntegrationId: null,
										folderId: null,
										transcriptionStatus: null,
										width: null,
										height: null,
										duration: null,
										createdAt: "2026-12-01T00:00:00.000Z",
										updatedAt: "2026-12-01T00:00:00.000Z",
									} as Parameters<typeof Video.Video.decodeSync>[0])
								: {
										id: "recording",
										ownerId: "owner",
										public: true,
										source: mocks.source,
									},
						]),
					),
			},
		}),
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
	isVideoLockedByShareableLinkLimit: mocks.overShareLimit,
}));

vi.mock("@/lib/free-plan-measure", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/free-plan-measure")>()),
	recordFreePlanOverLength: mocks.recordOverLength,
}));

import { GET } from "@/app/api/playlist/route";

const request = (type: string) =>
	GET(
		new Request(
			`https://cap.so/api/playlist?videoId=recording&videoType=${type}`,
		),
	);

const signed = (key: string) => `https://media.example.com/${key}?Signature=s`;

describe("HLS playlists on default storage", () => {
	beforeEach(() => {
		mocks.objects = {};
		mocks.source = { type: "MediaConvert" };
		mocks.decodeVideo = false;
		mocks.viewerId = null;
		mocks.overShareLimit.mockReset().mockResolvedValue(false);
	});
	afterAll(() => mocks.dispose());

	it("preserves a multivariant playlist and routes its rendition through the API", async () => {
		mocks.objects = {
			"owner/recording/output/video_recording_000.m3u8":
				'#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=5508776,CODECS="avc1.640033"\nvideo_recording_000_output.m3u8\n',
			"owner/recording/output/video_recording_000_output.m3u8":
				"#EXTM3U\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:4,\nvideo_recording_000_output_00001.ts\n#EXTINF:4,\r\nvideo_recording_000_output_00002.ts\r\n#EXT-X-ENDLIST\n",
		};
		for (const type of ["master", "video"]) {
			const response = await request(type);
			expect(response.status).toBe(200);
			expect(response.headers.get("content-type")).toBe(
				"application/vnd.apple.mpegurl",
			);
			const master = await response.text();
			expect(master).toContain("#EXT-X-STREAM-INF:BANDWIDTH=5508776");
			expect(master).toContain(
				"videoType=rendition&file=video_recording_000_output.m3u8",
			);
			expect(response.headers.get("cache-control")).toBe(
				"public, max-age=60, s-maxage=60, stale-while-revalidate=300",
			);
		}

		const rendition = await GET(
			new Request(
				"https://cap.so/api/playlist?videoId=recording&videoType=rendition&file=video_recording_000_output.m3u8",
			),
		);
		expect(rendition.status).toBe(200);
		const lines = (await rendition.text()).split("\n");
		expect(lines).toContain(
			signed("owner/recording/output/video_recording_000_output_00001.ts"),
		);
		expect(lines).toContain(
			signed("owner/recording/output/video_recording_000_output_00002.ts"),
		);
		expect(lines).toContain("#EXTINF:4,\r");
		expect(lines).toContain("#EXT-X-ENDLIST");
	});

	it("plays a stored HLS ladder through the decoded video source", async () => {
		mocks.decodeVideo = true;
		mocks.source = {
			type: "desktopMP4",
			hlsMasterKey: "owner/recording/hls/master.m3u8",
		};
		mocks.objects = {
			"owner/recording/hls/master.m3u8":
				"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\n360p.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720\n720p.m3u8\n",
			"owner/recording/hls/720p.m3u8":
				'#EXTM3U\n#EXT-X-MAP:URI="720p_init.m4s"\n#EXTINF:4,\n720p_000.m4s\n#EXT-X-ENDLIST\n',
		};

		const master = await request("ladder-master");
		expect(master.status).toBe(200);
		const masterText = await master.text();
		expect(masterText).toContain("videoType=ladder-rendition&file=720p.m3u8");
		expect(masterText).toContain("videoType=ladder-rendition&file=360p.m3u8");

		const rendition = await GET(
			new Request(
				"https://cap.so/api/playlist?videoId=recording&videoType=ladder-rendition&file=720p.m3u8",
			),
		);
		expect(rendition.status).toBe(200);
		const lines = (await rendition.text()).split("\n");
		expect(lines).toContain(
			`#EXT-X-MAP:URI="${signed("owner/recording/hls/720p_init.m4s")}"`,
		);
		expect(lines).toContain(signed("owner/recording/hls/720p_000.m4s"));
	});

	it("signs every segment of a combined-source playlist", async () => {
		mocks.source = { type: "local" };
		mocks.objects = {
			"owner/recording/combined-source/stream.m3u8":
				"#EXTM3U\n#EXTINF:3.427,\nsegment_000.ts\n#EXTINF:4,\nsegment_001.ts\n\n#EXT-X-ENDLIST",
		};
		const text = await (await request("video")).text();
		expect(text).toBe(
			`#EXTM3U\n#EXTINF:3.427,\n${signed("owner/recording/combined-source/segment_000.ts")}\n#EXTINF:4,\n${signed("owner/recording/combined-source/segment_001.ts")}\n\n#EXT-X-ENDLIST`,
		);
	});

	it("leaves absolute URIs alone", async () => {
		mocks.source = { type: "local" };
		mocks.objects = {
			"owner/recording/combined-source/stream.m3u8":
				"#EXTM3U\n#EXTINF:4,\nhttps://cdn.example.com/a.ts\n",
		};
		expect(await (await request("video")).text()).toContain(
			"\nhttps://cdn.example.com/a.ts\n",
		);
	});

	it("rejects an oversized playlist before signing it", async () => {
		mocks.source = { type: "local" };
		const segments = (count: number) =>
			`#EXTM3U\n${Array.from({ length: count }, (_, i) => `#EXTINF:4,\nsegment_${i}.ts`).join("\n")}\n`;
		mocks.objects = {
			"owner/recording/combined-source/stream.m3u8": segments(10_000),
		};
		expect((await request("video")).status).toBe(200);
		mocks.objects = {
			"owner/recording/combined-source/stream.m3u8": segments(10_001),
		};
		mocks.sign.mockClear();
		expect((await request("video")).status).toBe(400);
		expect(mocks.sign).not.toHaveBeenCalled();
	});

	it("returns 404 when the playlist is missing", async () => {
		expect((await request("master")).status).toBe(404);
		mocks.objects = {
			"owner/recording/output/video_recording_000.m3u8":
				"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nmissing.m3u8\n",
		};
		expect((await request("master")).status).toBe(404);
	});

	it("still redirects MP4 requests to a signed URL", async () => {
		const response = await request("mp4");
		expect(response.status).toBe(302);
		expect(response.headers.get("location")).toBe(
			signed("owner/recording/result.mp4"),
		);
	});

	it("refuses an over-limit video to anyone but its owner", async () => {
		mocks.overShareLimit.mockResolvedValue(true);
		mocks.sign.mockClear();
		for (const type of ["mp4", "master", "video"]) {
			expect((await request(type)).status).toBe(403);
		}
		mocks.viewerId = "viewer";
		expect((await request("mp4")).status).toBe(403);
		expect(mocks.sign).not.toHaveBeenCalled();
		expect(mocks.overShareLimit).toHaveBeenCalledWith("recording");

		mocks.viewerId = "owner";
		mocks.overShareLimit.mockClear();
		const response = await request("mp4");
		expect(response.status).toBe(302);
		expect(response.headers.get("location")).toBe(
			signed("owner/recording/result.mp4"),
		);
		expect(mocks.overShareLimit).not.toHaveBeenCalled();
	});

	it("keeps serving the video when the quota check fails", async () => {
		mocks.overShareLimit.mockRejectedValue(new Error("db down"));
		expect((await request("mp4")).status).toBe(302);
	});
});

describe("HLS playlists on custom storage", () => {
	const playlistKey = "owner/recording/combined-source/stream.m3u8";
	const segments = (count: number) =>
		`#EXTM3U\n${Array.from({ length: count }, (_, i) => `#EXTINF:4,\nsegment_${i}.ts`).join("\n")}\n`;

	beforeEach(() => {
		mocks.customBucket = true;
		mocks.source = { type: "local" };
		mocks.viewerId = null;
		mocks.overShareLimit.mockReset().mockResolvedValue(false);
		mocks.recordOverLength.mockReset().mockResolvedValue(false);
		mocks.sign.mockClear();
	});
	afterAll(() => {
		mocks.customBucket = false;
	});

	it("holds a combined-source playlist over the free limit before signing it", async () => {
		mocks.objects = { [playlistKey]: segments(100) };
		mocks.recordOverLength.mockResolvedValue(true);
		expect((await request("video")).status).toBe(403);
		expect(mocks.sign).not.toHaveBeenCalled();
		expect(mocks.recordOverLength).toHaveBeenCalledWith(
			"recording",
			playlistKey,
			400,
		);
	});

	it("serves a playlist the limit does not hold", async () => {
		mocks.objects = { [playlistKey]: segments(100) };
		expect((await request("video")).status).toBe(200);
		expect(mocks.sign).toHaveBeenCalledTimes(100);

		mocks.objects = { [playlistKey]: segments(2) };
		mocks.recordOverLength.mockClear();
		expect((await request("video")).status).toBe(200);
		expect(mocks.recordOverLength).not.toHaveBeenCalled();
	});
});
