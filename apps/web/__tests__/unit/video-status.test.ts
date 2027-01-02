import { Video } from "@cap/web-domain";
import { QueryClient } from "@tanstack/react-query";
import { Effect } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	rows: [] as { video: Record<string, unknown>; upload: unknown }[],
	allowed: true,
	assemblyKey: undefined as string | undefined,
	read: vi.fn(),
	transcribe: vi.fn(),
	generate: vi.fn(),
}));

vi.mock("@cap/database", () => ({
	db: () => ({
		select: () => ({
			from: () => ({
				leftJoin: () => ({
					where: async () => {
						mocks.read();
						return mocks.rows;
					},
				}),
			}),
		}),
	}),
}));
vi.mock("@cap/env", () => ({
	serverEnv: () => ({ ASSEMBLY_API_KEY: mocks.assemblyKey }),
}));
vi.mock("@cap/web-backend", async () => {
	const { Effect } = await import("effect");
	const { Policy } = await import("@cap/web-domain");
	class VideosPolicy extends Effect.Service<VideosPolicy>()("VideosPolicy", {
		sync: () => ({
			canViewLoaded: () =>
				mocks.allowed
					? Effect.void
					: Effect.fail(new Policy.PolicyDeniedError()),
		}),
	}) {}
	return {
		VideosPolicy,
		provideOptionalAuth: Effect.provide(VideosPolicy.Default),
	};
});
vi.mock("@/lib/server", () => ({ runPromiseExit: Effect.runPromiseExit }));
vi.mock("@/lib/ai/provider", () => ({ isAiConfigured: () => false }));
vi.mock("@/lib/desktop-segments-finalization", () => ({
	isRetryableDesktopSegmentsFinalizationError: () => false,
	queueDesktopSegmentsFinalization: vi.fn(),
}));
vi.mock("@/lib/generate-ai", () => ({ startAiGeneration: mocks.generate }));
vi.mock("@/lib/transcribe", () => ({ transcribeVideo: mocks.transcribe }));
vi.mock("@/utils/flags", () => ({ isAiGenerationEnabled: () => false }));

const { getVideoStatus } = await import("@/actions/videos/get-status");
const { videoStatusQueryOptions, VideoStatusNotFoundError } = await import(
	"@/lib/video-status-query"
);
const videoId = Video.VideoId.make("missing-video");

beforeEach(() => {
	mocks.rows = [];
	mocks.allowed = true;
	mocks.assemblyKey = undefined;
	mocks.read.mockClear();
});

describe("video status", () => {
	it("returns an expected missing result without triggering processing", async () => {
		await expect(getVideoStatus(videoId)).resolves.toEqual({
			success: false,
			reason: "not_found",
		});
		expect(mocks.transcribe).not.toHaveBeenCalled();
		expect(mocks.generate).not.toHaveBeenCalled();
	});

	it("keeps access denial separate from a missing video", async () => {
		mocks.allowed = false;
		mocks.rows = [{ video: { name: "Recording" }, upload: null }];
		await expect(getVideoStatus(videoId)).resolves.toEqual({ success: false });
		expect(mocks.transcribe).not.toHaveBeenCalled();
		expect(mocks.generate).not.toHaveBeenCalled();
	});

	it("preserves metadata for an available video", async () => {
		mocks.rows = [
			{
				video: { name: "Recording", transcriptionStatus: "COMPLETE" },
				upload: null,
			},
		];
		await expect(getVideoStatus(videoId)).resolves.toMatchObject({
			name: "Recording",
			transcriptionStatus: "COMPLETE",
		});
	});

	it("reads the video and its upload in one query while processing", async () => {
		mocks.assemblyKey = "key";
		mocks.rows = [
			{
				video: { name: "Recording", transcriptionStatus: null },
				upload: { videoId, phase: "processing", processingError: null },
			},
		];
		await expect(getVideoStatus(videoId)).resolves.toEqual({
			transcriptionStatus: null,
			aiGenerationStatus: null,
			name: "Recording",
			aiTitle: null,
			summary: null,
			chapters: null,
		});
		expect(mocks.read).toHaveBeenCalledTimes(1);
		expect(mocks.transcribe).not.toHaveBeenCalled();
	});

	it("does not retry missing videos even when initial data is cached", async () => {
		const client = new QueryClient();
		const options = videoStatusQueryOptions(videoId);
		client.setQueryData(options.queryKey, { name: "Old recording" });
		await expect(
			client.fetchQuery({ ...options, retryDelay: 0 }),
		).rejects.toBeInstanceOf(VideoStatusNotFoundError);
		expect(mocks.read).toHaveBeenCalledTimes(1);
		client.clear();
	});

	it("still retries other failures", async () => {
		const client = new QueryClient();
		let attempts = 0;
		const result = await client.fetchQuery({
			...videoStatusQueryOptions(videoId),
			retryDelay: 0,
			queryFn: async () => {
				attempts++;
				if (attempts < 3) throw new TypeError("Failed to fetch");
				return "recovered";
			},
		});
		expect(result).toBe("recovered");
		expect(attempts).toBe(3);
		client.clear();
	});
});
