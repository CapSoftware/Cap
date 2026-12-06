import { Effect } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	video: null as Record<string, unknown> | null,
	etag: '"etag-1"' as string | null,
	set: vi.fn(),
	sleep: vi.fn(),
	start: vi.fn(),
	startJob: vi.fn(),
	readJob: vi.fn(),
	put: vi.fn(),
	get: vi.fn(),
	head: vi.fn(),
	configured: vi.fn(),
	provider: "s3",
	beforeRead: vi.fn(),
	uploadRows: vi.fn((): unknown[] => []),
}));

function currentRows() {
	mocks.beforeRead();
	return mocks.video ? [structuredClone(mocks.video)] : [];
}

vi.mock("@cap/database", () => {
	const select = (fields?: unknown) => ({
		from: () => ({
			where: () => {
				const rows = Promise.resolve(
					fields ? mocks.uploadRows() : currentRows(),
				);
				return Object.assign(rows, { for: () => rows });
			},
		}),
	});
	const update = () => ({
		set: (values: { source: Record<string, unknown> }) => {
			mocks.set(values);
			if (mocks.video) mocks.video = { ...mocks.video, ...values };
			return { where: async () => undefined };
		},
	});
	return {
		db: () => ({
			select,
			update,
			transaction: async (run: (tx: unknown) => Promise<unknown>) =>
				run({ select, update }),
		}),
	};
});
vi.mock("@cap/database/schema", () => ({
	videos: { id: "id" },
	videoUploads: { videoId: "videoId" },
}));
vi.mock("drizzle-orm", () => ({ eq: vi.fn() }));
vi.mock("@cap/web-domain", () => ({
	Video: {
		VideoId: { make: (id: string) => id },
		getAudioLevelOutputKey: (video: {
			source: { audioLevelOutputKey?: string };
		}) => video.source.audioLevelOutputKey,
	},
}));
vi.mock("@cap/web-backend/src/Storage/recording-output", () => ({
	resolveRecordingObjectKey: (
		video: {
			source: { audioLevelOutputKey?: string; outputKey?: string };
		},
		key: string,
	) => video.source.audioLevelOutputKey ?? video.source.outputKey ?? key,
}));
vi.mock("@cap/web-backend/src/Storage/index", () => ({
	Storage: {
		getAccessForVideo: (
			_video: unknown,
			options?: { resolvePublishedOutput?: boolean },
		) => {
			expect(options).toEqual({ resolvePublishedOutput: false });
			return Effect.succeed([
				{
					provider: mocks.provider,
					headObject: mocks.head,
					getInternalSignedObjectUrl: mocks.get,
					getInternalPresignedPutUrl: mocks.put,
				},
			]);
		},
	},
}));
vi.mock("@/lib/video-storage", () => ({
	decodeStorageVideo: (value: unknown) => value,
}));
vi.mock("@/lib/workflow-runtime", () => ({
	runWorkflowPromise: (effect: Effect.Effect<unknown>) =>
		Effect.runPromise(effect),
}));
vi.mock("@/lib/media-client", () => ({
	isMediaServerConfigured: mocks.configured,
	startMediaServerVideoJob: mocks.startJob,
	readMediaServerVideoJob: mocks.readJob,
}));
vi.mock("workflow", () => ({ sleep: mocks.sleep }));
vi.mock("workflow/api", () => ({ start: mocks.start }));

import { shareHlsPrefix } from "@/lib/share-hls-prefix";
import {
	queueShareHlsLadder,
	SHARE_HLS_CACHE_CONTROL,
	shareHlsLadderWorkflow,
} from "@/workflows/share-hls-ladder";

const payload = { videoId: "video", userId: "owner" };
const sourcePrefix = (sourceKey: string, etag = "etag-1") =>
	shareHlsPrefix("owner", "video", sourceKey, etag);
const escape = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const masterKey = (sourceKey: string, etag = "etag-1") =>
	expect.stringMatching(
		new RegExp(
			`^${escape(sourcePrefix(sourceKey, etag))}[0-9a-f]{32}/master\\.m3u8$`,
		),
	);

function webVideo(source: Record<string, unknown> = {}, duration = 1_200) {
	return {
		id: "video",
		ownerId: "owner",
		duration,
		width: 1920,
		height: 1080,
		source: { type: "webMP4", ...source },
	};
}

function ladderStartBody() {
	const call = mocks.startJob.mock.calls.at(-1);
	expect(call?.[0]).toBe("/video/ladder");
	return call?.[1] as Record<string, unknown> & {
		uploads: Record<string, string>;
	};
}

beforeEach(() => {
	mocks.video = webVideo();
	mocks.etag = '"etag-1"';
	mocks.provider = "s3";
	mocks.set.mockReset();
	mocks.sleep.mockReset().mockResolvedValue(undefined);
	mocks.start.mockReset().mockResolvedValue({ runId: "run" });
	mocks.configured.mockReset().mockReturnValue(true);
	mocks.beforeRead.mockReset();
	mocks.uploadRows.mockReset().mockReturnValue([]);
	mocks.startJob
		.mockReset()
		.mockResolvedValue({ status: "started", jobId: "ladder-job" });
	mocks.readJob.mockReset().mockResolvedValue({
		status: "finished",
		progress: { phase: "complete" },
	});
	mocks.head
		.mockReset()
		.mockImplementation(() => Effect.succeed({ ETag: mocks.etag }));
	mocks.get
		.mockReset()
		.mockImplementation((key: string) =>
			Effect.succeed(`https://storage.example.com/${key}?get`),
		);
	mocks.put
		.mockReset()
		.mockImplementation((key: string) =>
			Effect.succeed(`https://storage.example.com/${key}?put`),
		);
});

describe("share HLS ladder workflow", () => {
	it("encodes a capped ladder with separate audio and records its master key", async () => {
		const result = await shareHlsLadderWorkflow(payload);
		expect(result).toEqual({
			status: "published",
			hlsMasterKey: masterKey("owner/video/result.mp4"),
		});
		const expectedKey =
			result.status === "published" ? result.hlsMasterKey : "";

		const body = ladderStartBody();
		expect(body).toMatchObject({
			videoId: "video",
			userId: "owner",
			videoUrl: "https://storage.example.com/owner/video/result.mp4?get",
			inputExtension: ".mp4",
			maxTier: "1080p",
			priority: "bulk",
			includeAudio: true,
			cacheControl: SHARE_HLS_CACHE_CONTROL,
		});
		const prefix = expectedKey.slice(0, -"master.m3u8".length);
		expect(prefix).toMatch(
			/^owner\/video\/\.recording\/outputs\/share-hls\/[0-9a-f]{24}\/[0-9a-f]{32}\/$/,
		);
		expect(Object.keys(body.uploads).sort()).toEqual(
			[
				"1080p.m3u8",
				"1080p.m4s",
				"360p.m3u8",
				"360p.m4s",
				"720p.m3u8",
				"720p.m4s",
				"audio.m3u8",
				"audio.m4s",
				"master.m3u8",
			].sort(),
		);
		for (const [name, url] of Object.entries(body.uploads))
			expect(url).toBe(`https://storage.example.com/${prefix}${name}?put`);
		expect(mocks.put).toHaveBeenCalledWith(
			`${prefix}master.m3u8`,
			{
				ContentType: "application/vnd.apple.mpegurl",
				CacheControl: SHARE_HLS_CACHE_CONTROL,
			},
			expect.anything(),
		);
		expect(mocks.put).toHaveBeenCalledWith(
			`${prefix}audio.m4s`,
			{ ContentType: "video/mp4", CacheControl: SHARE_HLS_CACHE_CONTROL },
			expect.anything(),
		);
		expect(mocks.set).toHaveBeenCalledExactlyOnceWith({
			source: { type: "webMP4", hlsMasterKey: expectedKey },
		});
	});

	it("leaves the video on its MP4 when the ladder job fails", async () => {
		mocks.readJob.mockResolvedValue({
			status: "finished",
			progress: { phase: "error" },
		});

		await expect(shareHlsLadderWorkflow(payload)).resolves.toEqual({
			status: "failed",
		});
		expect(mocks.set).not.toHaveBeenCalled();
		expect(mocks.video?.source).toEqual({ type: "webMP4" });
	});

	it("leaves the video on its MP4 when the media server has no ladder endpoint", async () => {
		mocks.startJob.mockResolvedValue({ status: "unavailable" });

		await expect(shareHlsLadderWorkflow(payload)).resolves.toEqual({
			status: "skipped",
		});
		expect(mocks.readJob).not.toHaveBeenCalled();
		expect(mocks.set).not.toHaveBeenCalled();
	});

	it("retries a busy media server, then gives up without touching the video", async () => {
		mocks.startJob.mockResolvedValue({ status: "busy" });

		await expect(shareHlsLadderWorkflow(payload)).resolves.toEqual({
			status: "skipped",
		});
		expect(mocks.startJob).toHaveBeenCalledTimes(40);
		expect(mocks.set).not.toHaveBeenCalled();
	});

	it("gives every start its own prefix so a refused start cannot share files", async () => {
		mocks.startJob
			.mockResolvedValueOnce({ status: "busy" })
			.mockResolvedValueOnce({ status: "started", jobId: "ladder-job" });

		const result = await shareHlsLadderWorkflow(payload);
		expect(result.status).toBe("published");
		const [first, second] = mocks.startJob.mock.calls.map(
			([, body]) => (body as { uploads: Record<string, string> }).uploads,
		);
		expect(first?.["master.m3u8"]).not.toBe(second?.["master.m3u8"]);
		expect(second?.["master.m3u8"]).toBe(
			`https://storage.example.com/${result.status === "published" ? result.hlsMasterKey : ""}?put`,
		);
	});

	it("does not resend a start the media server may have accepted", async () => {
		mocks.startJob.mockResolvedValue({ status: "unconfirmed" });

		await expect(shareHlsLadderWorkflow(payload)).resolves.toEqual({
			status: "skipped",
		});
		expect(mocks.startJob).toHaveBeenCalledOnce();
		expect(mocks.set).not.toHaveBeenCalled();
	});

	it("waits for an edit holding the video before recording the ladder", async () => {
		mocks.uploadRows
			.mockReturnValueOnce([{ videoId: "video" }])
			.mockReturnValueOnce([{ videoId: "video" }]);

		await expect(shareHlsLadderWorkflow(payload)).resolves.toMatchObject({
			status: "published",
		});
		expect(mocks.sleep).toHaveBeenCalledWith(60_000);
		expect(mocks.set).toHaveBeenCalledOnce();
	});

	it("leaves a ladder to the edit that replaced the MP4 while it waited", async () => {
		mocks.uploadRows.mockImplementationOnce(() => {
			mocks.etag = '"edited"';
			return [{ videoId: "video" }];
		});

		await expect(shareHlsLadderWorkflow(payload)).resolves.toEqual({
			status: "skipped",
		});
		expect(mocks.startJob).toHaveBeenCalledOnce();
		expect(mocks.set).not.toHaveBeenCalled();
	});

	it("waits for loudness-levelled audio and encodes the ladder from it", async () => {
		const levelled = "owner/video/.recording/outputs/audio-quality-v3/a.mp4";
		mocks.video = webVideo({}, 120);
		let reads = 0;
		mocks.beforeRead.mockImplementation(() => {
			reads++;
			if (reads === 3 && mocks.video)
				mocks.video = webVideo(
					{
						audioLevelSourceKey: "owner/video/result.mp4",
						audioLevelOutputKey: levelled,
					},
					120,
				);
		});

		await expect(shareHlsLadderWorkflow(payload)).resolves.toEqual({
			status: "published",
			hlsMasterKey: masterKey(levelled),
		});
		expect(mocks.sleep.mock.calls.slice(0, 2)).toEqual([[15_000], [15_000]]);
		expect(ladderStartBody().videoUrl).toBe(
			`https://storage.example.com/${levelled}?get`,
		);
	});

	it("stops waiting for levelled audio after the publication window", async () => {
		mocks.video = webVideo({}, 120);

		await expect(shareHlsLadderWorkflow(payload)).resolves.toMatchObject({
			status: "published",
		});
		expect(
			mocks.sleep.mock.calls.filter(([ms]) => ms === 15_000).length,
		).toBeGreaterThanOrEqual(10);
		expect(ladderStartBody().videoUrl).toBe(
			"https://storage.example.com/owner/video/result.mp4?get",
		);
	});

	it("encodes again when the MP4 is replaced while the ladder encodes", async () => {
		mocks.readJob.mockImplementationOnce(async () => {
			mocks.etag = '"etag-2"';
			return { status: "finished", progress: { phase: "complete" } };
		});

		await expect(shareHlsLadderWorkflow(payload)).resolves.toEqual({
			status: "published",
			hlsMasterKey: masterKey("owner/video/result.mp4", "etag-2"),
		});
		expect(mocks.startJob).toHaveBeenCalledTimes(2);
		expect(mocks.set).toHaveBeenCalledOnce();
	});

	it("does not publish a ladder for an MP4 that changed twice", async () => {
		let etag = 1;
		mocks.readJob.mockImplementation(async () => {
			etag++;
			mocks.etag = `"etag-${etag}"`;
			return { status: "finished", progress: { phase: "complete" } };
		});

		await expect(shareHlsLadderWorkflow(payload)).resolves.toEqual({
			status: "skipped",
		});
		expect(mocks.set).not.toHaveBeenCalled();
	});

	it.each([
		["a short clip", () => webVideo({}, 6)],
		[
			"a video too small for two rungs",
			() => ({ ...webVideo(), width: 854, height: 480 }),
		],
		[
			"a segmented recording",
			() => ({ ...webVideo(), source: { type: "desktopSegments" } }),
		],
		["a video of another user", () => ({ ...webVideo(), ownerId: "other" })],
		[
			"a video whose current ladder is recorded",
			() =>
				webVideo({
					hlsMasterKey: `${sourcePrefix("owner/video/result.mp4")}0123456789abcdef0123456789abcdef/master.m3u8`,
				}),
		],
	])("skips %s", async (_name, make) => {
		mocks.video = make();

		await expect(shareHlsLadderWorkflow(payload)).resolves.toEqual({
			status: "skipped",
		});
		expect(mocks.startJob).not.toHaveBeenCalled();
		expect(mocks.set).not.toHaveBeenCalled();
	});

	it("skips storage that is not S3", async () => {
		mocks.provider = "googleDrive";

		await expect(shareHlsLadderWorkflow(payload)).resolves.toEqual({
			status: "skipped",
		});
		expect(mocks.startJob).not.toHaveBeenCalled();
	});

	it("keeps ladders of different MP4 contents apart", () => {
		expect(shareHlsPrefix("o", "v", "o/v/result.mp4", "a")).not.toBe(
			shareHlsPrefix("o", "v", "o/v/result.mp4", "b"),
		);
		expect(shareHlsPrefix("o", "v", "o/v/result.mp4", "a")).not.toBe(
			shareHlsPrefix("o", "v", "o/v/.recording/outputs/x.mp4", "a"),
		);
	});
});

describe("queueing the share HLS ladder", () => {
	it("starts the ladder workflow for the video", async () => {
		await queueShareHlsLadder("video", "owner");
		expect(mocks.start).toHaveBeenCalledExactlyOnceWith(
			shareHlsLadderWorkflow,
			[{ videoId: "video", userId: "owner" }],
		);
	});

	it("never fails the caller when the workflow cannot start", async () => {
		mocks.start.mockRejectedValue(new Error("queue down"));
		const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
		await expect(queueShareHlsLadder("video", "owner")).resolves.toBe(
			undefined,
		);
		warn.mockRestore();
	});

	it("does nothing without a media server", async () => {
		mocks.configured.mockReturnValue(false);
		await queueShareHlsLadder("video", "owner");
		expect(mocks.start).not.toHaveBeenCalled();
	});
});
