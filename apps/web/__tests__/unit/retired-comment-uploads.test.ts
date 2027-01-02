import { Effect, Option } from "effect";
import { beforeEach, expect, it, vi } from "vitest";
import { cleanupExpiredMediaProcessingBudgets } from "@/lib/media-processing-budget";
import { cleanupRetiredCommentUploads } from "@/lib/retired-comment-uploads";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	list: vi.fn(),
	remove: vi.fn(),
}));

vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	return { db: () => drizzle(mocks.query) };
});
vi.mock("@cap/web-domain", () => ({
	Video: { VideoId: { make: (id: string) => id } },
	Comment: { CommentId: { make: (id: string) => id } },
}));
vi.mock("@cap/web-backend", () => ({
	VideosRepo: Effect.succeed({
		getById: (id: string) =>
			Effect.succeed(Option.some([{ id, ownerId: "owner" }])),
	}),
	Storage: {
		getAccessForVideo: () =>
			Effect.succeed([{ listObjects: mocks.list, deleteObject: mocks.remove }]),
	},
}));
vi.mock("@/lib/server", () => ({ runPromise: Effect.runPromise }));

const prefix = "owner/video/comments/upload/";
const marker = "discarded-comment:video:upload";

beforeEach(() => {
	mocks.query
		.mockReset()
		.mockResolvedValueOnce({ rows: [[marker]] })
		.mockImplementation(async (query: string) => ({
			rows: query.startsWith("select")
				? []
				: [{ affectedRows: 1, insertId: 0 }],
		}));
	mocks.list.mockReturnValue(
		Effect.succeed({
			Contents: [
				{ Key: `${prefix}media.webm` },
				{ Key: `${prefix}thumbnail.jpg` },
				{ Key: "owner/video/comments/other/media.webm" },
			],
		}),
	);
	mocks.remove.mockReturnValue(Effect.void);
});

it("leaves expired retirements for the storage sweep", async () => {
	mocks.query.mockReset().mockResolvedValue({ rows: [{ affectedRows: 1 }] });
	await cleanupExpiredMediaProcessingBudgets();
	expect(mocks.query).toHaveBeenCalledWith(
		expect.stringContaining("not like"),
		expect.arrayContaining(["discarded-comment:%"]),
		"execute",
	);
});

it("recovers abandoned cleanup after expiry without deleting a sibling upload", async () => {
	await cleanupRetiredCommentUploads();
	expect(mocks.list).toHaveBeenCalledWith(expect.objectContaining({ prefix }));
	expect(mocks.remove.mock.calls).toEqual([
		[`${prefix}media.webm`],
		[`${prefix}thumbnail.jpg`],
	]);
	expect(mocks.query).toHaveBeenLastCalledWith(
		expect.stringContaining("delete from"),
		expect.arrayContaining([marker]),
		"execute",
	);
});

it("never cleans media for a saved comment", async () => {
	mocks.query.mockResolvedValueOnce({ rows: [["upload"]] });
	await cleanupRetiredCommentUploads();
	expect(mocks.list).not.toHaveBeenCalled();
	expect(mocks.remove).not.toHaveBeenCalled();
});

it("retains a failed retirement for a later sweep", async () => {
	mocks.remove.mockReturnValue(Effect.fail(new Error("storage unavailable")));
	await cleanupRetiredCommentUploads();
	expect(mocks.query).toHaveBeenLastCalledWith(
		expect.stringContaining("update `media_processing_budgets`"),
		expect.arrayContaining([marker]),
		"execute",
	);
	expect(
		mocks.query.mock.calls.some(([query]) => query.startsWith("delete")),
	).toBe(false);
});
