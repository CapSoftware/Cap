import { Comment, Video } from "@cap/web-domain";
import { Effect, Option } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
	query: vi.fn(),
	getCurrentUser: vi.fn(),
	revalidatePath: vi.fn(),
}));

vi.mock("@cap/database", async () => {
	const { drizzle } = await import("drizzle-orm/mysql-proxy");
	const client = drizzle(mocks.query);
	return {
		db: () => ({
			transaction: <T>(callback: (tx: typeof client) => Promise<T>) =>
				callback(client),
		}),
	};
});
vi.mock("@cap/database/auth/session", () => ({
	getCurrentUser: mocks.getCurrentUser,
}));
vi.mock("@cap/web-backend", () => ({
	VideosRepo: Effect.succeed({ getById: () => Effect.succeed(Option.none()) }),
}));
vi.mock("@/lib/server", () => ({ runPromise: Effect.runPromise }));
vi.mock("next/cache", () => ({ revalidatePath: mocks.revalidatePath }));

import { deleteComment } from "@/actions/videos/delete-comment";

const commentId = Comment.CommentId.make("reaction");
const videoId = Video.VideoId.make("video");

beforeEach(() => {
	mocks.getCurrentUser.mockResolvedValue({ id: "viewer" });
	mocks.query.mockReset();
	mocks.query.mockResolvedValue({ rows: [{ affectedRows: 1, insertId: 0 }] });
	mocks.query.mockResolvedValueOnce({
		rows: [[commentId, videoId, null, null]],
	});
	mocks.query.mockResolvedValueOnce({ rows: [[videoId]] });
});

describe("deleted comment notifications", () => {
	it.each([null, Comment.CommentId.make("")])(
		"removes the reaction notification for a root with parent %j",
		async (parentId) => {
			await expect(
				deleteComment({ commentId, videoId, parentId }),
			).resolves.toEqual({ success: true });

			expect(mocks.query).toHaveBeenCalledWith(
				expect.stringContaining("delete from `comments`"),
				[commentId, "viewer"],
				"execute",
			);
			expect(mocks.query).toHaveBeenCalledWith(
				expect.stringContaining(
					"where (`notifications`.`type` in (?, ?) and JSON_EXTRACT(`notifications`.`data`, '$.comment.id') = ?)",
				),
				["comment", "reaction", commentId],
				"execute",
			);
			expect(mocks.revalidatePath).toHaveBeenCalledWith(`/s/${videoId}`);
		},
	);

	it.each([null, Comment.CommentId.make("parent")])(
		"locks the stored video before deleting feedback with parent %j",
		async (parentId) => {
			await deleteComment({
				commentId,
				videoId: Video.VideoId.make("other"),
				parentId,
			});
			expect(mocks.query.mock.calls[1]).toEqual([
				expect.stringMatching(/from `videos` .*for share/),
				[videoId],
				"all",
			]);
			expect(mocks.query.mock.calls[2]?.[0]).toContain(
				"delete from `comments`",
			);
		},
	);

	it("retires older media uploads before deleting the comment", async () => {
		mocks.query
			.mockReset()
			.mockResolvedValueOnce({
				rows: [
					[commentId, videoId, "owner/video/comments/reaction/media.mp4", null],
				],
			})
			.mockResolvedValueOnce({ rows: [[videoId]] })
			.mockResolvedValue({ rows: [{ affectedRows: 1, insertId: 0 }] });
		await deleteComment({ commentId, videoId, parentId: null });
		expect(mocks.query.mock.calls[1]?.[0]).toContain("for share");
		expect(mocks.query.mock.calls[2]?.[0]).toContain(
			"insert into `media_processing_budgets`",
		);
		expect(mocks.query.mock.calls[2]?.[1]).toContain(
			"discarded-comment:video:reaction",
		);
		expect(mocks.query.mock.calls[3]?.[0]).toContain("delete from `comments`");
	});

	it("removes reply notifications for replies to a deleted root", async () => {
		await deleteComment({ commentId, videoId, parentId: null });

		expect(mocks.query).toHaveBeenCalledWith(
			expect.stringContaining(
				"where (`notifications`.`type` = ? and JSON_EXTRACT(`notifications`.`data`, '$.parentCommentId') = ?)",
			),
			["reply", commentId],
			"execute",
		);
	});

	it("still removes only the reply notification when deleting a reply", async () => {
		await deleteComment({
			commentId,
			videoId,
			parentId: Comment.CommentId.make("parent"),
		});

		const deletes = mocks.query.mock.calls.filter(([query]) =>
			query.startsWith("delete from `notifications`"),
		);
		expect(deletes).toEqual([
			[
				expect.stringContaining("'$.comment.id'"),
				["reply", commentId],
				"execute",
			],
		]);
	});

	it("does not delete notifications for a missing or unowned comment", async () => {
		mocks.query.mockReset();
		mocks.query.mockResolvedValue({ rows: [] });
		vi.spyOn(console, "error").mockImplementation(() => {});

		await expect(
			deleteComment({ commentId, videoId, parentId: null }),
		).rejects.toThrow("Comment not found or you don't have permission");

		expect(mocks.query).toHaveBeenCalledExactlyOnceWith(
			expect.stringContaining("`comments`.`authorId` = ?"),
			[commentId, "viewer", 1],
			"all",
		);
		expect(mocks.revalidatePath).not.toHaveBeenCalled();
	});
});
