import type { HttpApi } from "@effect/platform";
import type { Context, Layer as EffectLayer } from "effect";
import { afterAll, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	objects: {} as Record<string, string>,
	source: { type: "MediaConvert" } as { type: string },
	sign: vi.fn(),
	prefixSignerEnabled: false,
	signPrefix: vi.fn(),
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
	const { CurrentUser } = await import("@cap/web-domain");
	const bucket = {
		provider: "s3",
		getObject: (key: string) =>
			Effect.succeed(Option.fromNullable(mocks.objects[key])),
		getSignedObjectUrl: (key: string) =>
			Effect.sync(() => {
				mocks.sign(key);
				return `https://media.example.com/${key}?Signature=s`;
			}),
		get getSignedPrefixSigner() {
			return mocks.prefixSignerEnabled
				? (prefix: string) =>
						Effect.sync(() => {
							mocks.signPrefix(prefix);
							return (key: string) =>
								`https://cdn.example.com/${key}?Policy=p&Signature=s&Key-Pair-Id=K`;
						})
				: undefined;
		},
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
							{ id: "recording", ownerId: "owner", source: mocks.source },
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
		mocks.viewerId = null;
		mocks.overShareLimit.mockReset().mockResolvedValue(false);
	});
	afterAll(() => mocks.dispose());

	it("serves the rendition of a multivariant playlist with signed segments", async () => {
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
			const lines = (await response.text()).split("\n");
			expect(lines).toContain(
				signed("owner/recording/output/video_recording_000_output_00001.ts"),
			);
			expect(lines).toContain(
				signed("owner/recording/output/video_recording_000_output_00002.ts"),
			);
			expect(lines).toContain("#EXTINF:4,\r");
			expect(lines).toContain("#EXT-X-ENDLIST");
			expect(lines.some((line) => line.endsWith(".ts"))).toBe(false);
		}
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

	it("uses one prefix signature for completed flat playlists and falls back otherwise", async () => {
		mocks.prefixSignerEnabled = true;
		try {
			mocks.source = { type: "MediaConvert" };
			mocks.objects = {
				"owner/recording/output/video_recording_000.m3u8":
					"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\n720p/stream.m3u8\n",
				"owner/recording/output/720p/stream.m3u8":
					"#EXTM3U\n#EXTINF:4,\nseg_0.ts\n#EXTINF:4,\nseg_1.ts\n#EXT-X-ENDLIST\n",
			};
			mocks.sign.mockClear();
			mocks.signPrefix.mockClear();
			const okRes = await request("video");
			expect(okRes.status).toBe(200);
			expect(mocks.signPrefix).toHaveBeenCalledExactlyOnceWith(
				"owner/recording/output/720p/",
			);
			expect(mocks.sign).not.toHaveBeenCalled();

			for (const body of [
				"#EXTM3U\n#EXTINF:4,\nseg_0.ts\n",
				"#EXTM3U\n#EXTINF:4,\nsub/seg_0.ts\n#EXT-X-ENDLIST\n",
				"#EXTM3U\n#EXTINF:4,\nseg 0.ts\n#EXT-X-ENDLIST\n",
				'#EXTM3U\n#EXT-X-MAP:URI="init.mp4"\n#EXTINF:4,\nseg_0.m4s\n#EXT-X-ENDLIST\n',
			]) {
				mocks.source = { type: "local" };
				mocks.objects = {
					"owner/recording/combined-source/stream.m3u8": body,
				};
				mocks.sign.mockClear();
				mocks.signPrefix.mockClear();
				expect((await request("video")).status).toBe(200);
				expect(mocks.signPrefix).not.toHaveBeenCalled();
				expect(mocks.sign).toHaveBeenCalled();
			}

			mocks.source = { type: "MediaConvert" };
			mocks.objects = {
				"owner/recording/output/video_recording_000.m3u8":
					"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\ninner.m3u8\n",
				"owner/recording/output/inner.m3u8":
					"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\nnested.m3u8\n#EXT-X-ENDLIST\n",
			};
			mocks.sign.mockClear();
			mocks.signPrefix.mockClear();
			expect((await request("video")).status).toBe(200);
			expect(mocks.signPrefix).not.toHaveBeenCalled();
			expect(mocks.sign).toHaveBeenCalledExactlyOnceWith(
				"owner/recording/output/nested.m3u8",
			);
		} finally {
			mocks.prefixSignerEnabled = false;
		}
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
