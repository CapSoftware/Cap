import { Effect, Option } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	head: vi.fn(),
	mediaHead: vi.fn(),
	discard: vi.fn(),
	current: vi.fn(),
	initialJob: vi.fn(),
	commit: vi.fn(),
	begin: vi.fn(),
	retire: vi.fn(),
	retired: vi.fn(),
	expiresAt: vi.fn(),
	insert: vi.fn(),
}));

const video = {
	id: "video-1",
	ownerId: "owner-1",
	source: {},
	bucketId: Option.none(),
	storageIntegrationId: Option.none(),
};
const mediaKey = "owner-1/video-1/comments/comment-1/media.webm";
const thumbnailKey = "owner-1/video-1/comments/comment-1/thumbnail.jpg";

vi.mock("@cap/database", () => ({
	db: () => ({
		select: () => ({
			from: () => ({ where: () => ({ limit: mocks.initialJob }) }),
		}),
		async transaction<T>(run: (tx: unknown) => Promise<T>): Promise<T> {
			mocks.begin();
			const result = await run({
				...this,
				select: () => ({
					from: () => ({
						where: () => ({ for: mocks.current, limit: mocks.retired }),
					}),
				}),
			});
			mocks.commit();
			return result;
		},
		insert: (table: unknown) => ({
			values: table === budgets ? mocks.retire : mocks.insert,
		}),
	}),
}));
const budgets = vi.hoisted(() => ({ id: "budgetId" }));
vi.mock("@cap/database/schema", () => ({
	mediaProcessingBudgets: budgets,
	videoProcessingJobs: { generation: "generation", videoId: "videoId" },
	comments: {},
	videos: { id: "videoId" },
}));
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: async () => ({ id: "user-1", name: "User" }),
}));
vi.mock("@cap/web-domain", () => ({
	Policy: { withPublicPolicy: () => (effect: unknown) => effect },
}));
vi.mock("@cap/web-backend", () => ({
	provideOptionalAuth: (effect: unknown) => effect,
	verifyCommentMediaUploadToken: () => ({
		expiresAt: mocks.expiresAt(),
		userId: "user-1",
		videoId: "video-1",
		commentId: "comment-1",
		kind: "video",
		key: mediaKey,
		thumbnailKey,
		contentType: "video/webm",
	}),
	VideosRepo: Effect.succeed({
		getById: () => Effect.succeed(Option.some([video])),
	}),
	VideosPolicy: Effect.succeed({ canView: () => Effect.void }),
	Storage: {
		getAccessForVideo: () =>
			Effect.succeed([
				{
					deleteObjects: mocks.discard,
					headObject: (key: string) =>
						key === thumbnailKey ? mocks.head() : mocks.mediaHead(),
				},
			]),
	},
}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@/lib/comment-media", () => ({ sanitizeWaveform: () => undefined }));
vi.mock("@/lib/media-comments", () => ({
	canUseMediaComments: async () => true,
}));
vi.mock("@/lib/Notification", () => ({ createNotification: vi.fn() }));
vi.mock("@/lib/server", () => ({ runPromiseExit: Effect.runPromiseExit }));

import { newMediaComment } from "@/actions/videos/new-media-comment";

function storageError(cause: unknown) {
	return { _tag: "StorageError", cause: { _tag: "S3Error", cause } };
}

function s3Error(name: string, httpStatusCode: number) {
	return Object.assign(new Error(name), {
		name,
		$metadata: { httpStatusCode },
	});
}

async function postComment(timestamp: number | null = null) {
	return newMediaComment({
		videoId: "video-1" as never,
		commentId: "comment-1" as never,
		uploadToken: "token",
		kind: "video",
		durationSeconds: 5,
		parentCommentId: "" as never,
		timestamp,
		hasThumbnail: true,
		authorImage: null,
	});
}

function savedThumbnailKey() {
	return mocks.insert.mock.calls[0]?.[0]?.mediaMeta?.thumbnailKey;
}

describe("newMediaComment thumbnail check", () => {
	beforeEach(() => {
		mocks.head.mockReset();
		mocks.initialJob.mockResolvedValue([]);
		mocks.commit.mockReset();
		mocks.retire.mockReset();
		mocks.expiresAt.mockReturnValue(Date.now() + 60_000);
		mocks.retired.mockResolvedValue([]);
		mocks.retire.mockResolvedValue(undefined);
		mocks.mediaHead
			.mockReset()
			.mockReturnValue(Effect.succeed({ ContentLength: 4096 }));
		mocks.current.mockReset().mockResolvedValue([video]);
		mocks.discard.mockReset().mockReturnValue(Effect.void);
		mocks.insert.mockReset().mockResolvedValue(undefined);
	});

	it("keeps the thumbnail when its HEAD request fails transiently", async () => {
		mocks.head.mockReturnValue(
			Effect.fail(storageError(s3Error("ServiceUnavailable", 503))),
		);

		await postComment();

		expect(savedThumbnailKey()).toBe(thumbnailKey);
	});

	it("keeps the thumbnail when its HEAD request hits a network error", async () => {
		mocks.head.mockReturnValue(
			Effect.fail(storageError(new Error("socket hang up"))),
		);

		await postComment();

		expect(savedThumbnailKey()).toBe(thumbnailKey);
	});

	it("drops a thumbnail that storage reports missing", async () => {
		mocks.head.mockReturnValue(
			Effect.fail(storageError(s3Error("NotFound", 404))),
		);

		await postComment();

		expect(mocks.insert).toHaveBeenCalledOnce();
		expect(savedThumbnailKey()).toBeUndefined();
	});

	it("drops a thumbnail that Google Drive reports missing", async () => {
		mocks.head.mockReturnValue(
			Effect.fail({
				_tag: "StorageError",
				cause: Object.assign(new Error("Storage object not found"), {
					name: "GoogleDriveRequestError",
					status: 404,
				}),
			}),
		);

		await postComment();

		expect(mocks.insert).toHaveBeenCalledOnce();
		expect(savedThumbnailKey()).toBeUndefined();
	});

	it.each([false, true])(
		"discards only unclaimed uploads after an edit (already saved: %s)",
		async (saved) => {
			mocks.head.mockReturnValue(Effect.succeed({ ContentLength: 128 }));
			mocks.current
				.mockResolvedValueOnce([{ ...video, source: { outputKey: "new.mp4" } }])
				.mockResolvedValueOnce(saved ? [{ id: "comment-1" }] : []);
			await expect(postComment(1)).rejects.toThrow("Video was edited");
			expect(mocks.insert).not.toHaveBeenCalled();
			if (saved) {
				expect(mocks.retire).not.toHaveBeenCalled();
				expect(mocks.discard).not.toHaveBeenCalled();
			} else {
				expect(mocks.retire).toHaveBeenCalledBefore(mocks.commit);
				expect(mocks.commit).toHaveBeenCalledBefore(mocks.discard);
				expect(mocks.discard).toHaveBeenCalledWith([
					{ Key: mediaKey },
					{ Key: thumbnailKey },
				]);
			}
		},
	);

	it("does not hold a database connection while checking storage", async () => {
		mocks.head.mockReturnValue(Effect.succeed({ ContentLength: 128 }));
		await postComment();
		expect(mocks.head).toHaveBeenCalledBefore(mocks.begin);
		expect(mocks.mediaHead).toHaveBeenCalledBefore(mocks.begin);
		expect(mocks.current).toHaveBeenCalledWith("update");
		expect(mocks.insert.mock.calls[0]?.[0].mediaMeta.size).toBe(4096);
	});

	it("rejects missing uploads before opening a transaction", async () => {
		mocks.head.mockReturnValue(Effect.succeed({ ContentLength: 128 }));
		mocks.mediaHead.mockReturnValue(
			Effect.fail(storageError(s3Error("NotFound", 404))),
		);
		await expect(postComment()).rejects.toThrow("Upload not found");
		expect(mocks.begin).not.toHaveBeenCalled();
		expect(mocks.insert).not.toHaveBeenCalled();
	});

	it("blocks an untimed retry that verified the upload before cleanup committed", async () => {
		const verified = Promise.withResolvers<void>();
		const resume = Promise.withResolvers<void>();
		mocks.head
			.mockReturnValueOnce(
				Effect.promise(async () => {
					verified.resolve();
					await resume.promise;
					return { ContentLength: 128 };
				}),
			)
			.mockReturnValue(Effect.succeed({ ContentLength: 128 }));
		mocks.current
			.mockResolvedValueOnce([{ ...video, source: { outputKey: "new.mp4" } }])
			.mockResolvedValueOnce([])
			.mockResolvedValue([video]);
		mocks.retire.mockImplementation(({ id }: { id: string }) => {
			mocks.retired.mockResolvedValue([{ id }]);
		});
		const retry = postComment();
		try {
			await Promise.race([verified.promise, retry]);
			expect(mocks.mediaHead).toHaveBeenCalledOnce();
			await expect(postComment(1)).rejects.toThrow("Video was edited");
			expect(mocks.discard).toHaveBeenCalledOnce();
		} finally {
			resume.resolve();
			await expect(retry).rejects.toThrow("Upload not found");
		}
		expect(mocks.insert).not.toHaveBeenCalled();
	});

	it.each(["unclaimed", "saved", "consumed"])(
		"handles a token for a previously %s upload expiring while waiting for the recording",
		async (state) => {
			mocks.head.mockReturnValue(Effect.succeed({ ContentLength: 128 }));
			const expiresAt = Date.now() - 1;
			mocks.expiresAt.mockReturnValue(expiresAt);
			mocks.current
				.mockResolvedValueOnce([video])
				.mockResolvedValueOnce(state === "saved" ? [{ id: "comment-1" }] : []);
			if (state === "consumed")
				mocks.retired.mockResolvedValueOnce([
					{ id: "consumed-comment:video-1:comment-1" },
				]);
			await expect(postComment()).rejects.toThrow("Invalid upload token");
			expect(mocks.insert).not.toHaveBeenCalled();
			if (state === "unclaimed") {
				expect(mocks.retire).toHaveBeenCalledWith({
					id: "discarded-comment:video-1:comment-1",
					limitBytes: 0,
					expiresAt: new Date(expiresAt),
				});
				expect(mocks.retire).toHaveBeenCalledBefore(mocks.commit);
				expect(mocks.commit).toHaveBeenCalledBefore(mocks.discard);
				expect(mocks.discard).toHaveBeenCalledWith([
					{ Key: mediaKey },
					{ Key: thumbnailKey },
				]);
			} else {
				expect(mocks.retire).not.toHaveBeenCalled();
				expect(mocks.discard).not.toHaveBeenCalled();
			}
		},
	);

	it("does not recreate a deleted media comment on a retry that already passed HEAD", async () => {
		mocks.head.mockReturnValue(Effect.void);
		mocks.retire.mockImplementation(({ id }: { id: string }) =>
			mocks.retired.mockResolvedValue([{ id }]),
		);
		await postComment();
		expect(mocks.retire).toHaveBeenCalledBefore(mocks.commit);
		mocks.current.mockResolvedValueOnce([video]).mockResolvedValueOnce([]);
		await expect(postComment()).rejects.toThrow("Upload not found");
		expect(mocks.insert).toHaveBeenCalledOnce();
		expect(mocks.discard).not.toHaveBeenCalled();
	});

	it("retries disposal after losing the retirement commit response", async () => {
		mocks.head.mockReturnValue(Effect.void);
		mocks.current
			.mockResolvedValueOnce([{ ...video, source: { outputKey: "new.mp4" } }])
			.mockResolvedValueOnce([])
			.mockResolvedValueOnce([video])
			.mockResolvedValueOnce([]);
		mocks.retire.mockImplementation(({ id }: { id: string }) =>
			mocks.retired.mockResolvedValue([{ id }]),
		);
		mocks.commit.mockImplementationOnce(() => {
			throw new Error("lost commit");
		});
		await expect(postComment(1)).rejects.toThrow("lost commit");
		expect(mocks.discard).not.toHaveBeenCalled();
		await expect(postComment()).rejects.toThrow("Upload not found");
		expect(mocks.discard).toHaveBeenCalledWith([
			{ Key: mediaKey },
			{ Key: thumbnailKey },
		]);
		expect(mocks.insert).not.toHaveBeenCalled();
	});

	it.each([true, false])(
		"checks the original processing generation when publishing (same generation: %s)",
		async (same) => {
			const generation = "94a7ddd3-0021-4000-a882-d95ddce9ad53";
			const original = video.source;
			try {
				video.source = { type: "desktopSegments" };
				mocks.head.mockReturnValue(Effect.void);
				mocks.initialJob.mockResolvedValue([
					{
						generation: same
							? generation
							: "af6e6f3b-40f7-4dd4-a8ad-df8a149195ac",
					},
				]);
				mocks.current
					.mockResolvedValueOnce([{ generation }])
					.mockResolvedValueOnce([
						{
							...video,
							source: {
								type: "desktopMP4",
								outputKey: `owner-1/video-1/.recording/outputs/${generation}/attempt-1.mp4`,
							},
						},
					])
					.mockResolvedValueOnce([]);
				if (same) {
					await postComment(1);
					expect(mocks.insert).toHaveBeenCalledOnce();
				} else {
					await expect(postComment(1)).rejects.toThrow("Video was edited");
					expect(mocks.insert).not.toHaveBeenCalled();
				}
				expect(mocks.current).toHaveBeenNthCalledWith(1, "share");
				expect(mocks.current).toHaveBeenNthCalledWith(2, "update");
			} finally {
				video.source = original;
			}
		},
	);

	it("keeps a thumbnail that exists", async () => {
		mocks.head.mockReturnValue(Effect.succeed({ ContentLength: 128 }));

		await postComment();

		expect(savedThumbnailKey()).toBe(thumbnailKey);
	});
});
