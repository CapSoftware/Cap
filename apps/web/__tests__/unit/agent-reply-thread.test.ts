import { Database, type DbClient } from "@cap/web-backend/src/Database";
import {
	type Agent,
	Comment,
	Organisation,
	User,
	Video,
} from "@cap/web-domain";
import { drizzle } from "drizzle-orm/mysql-proxy";
import { Effect } from "effect";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createAgentFeedback } from "@/lib/agent-write";
import { createNotification } from "@/lib/Notification";

vi.mock("server-only", () => ({}));
vi.mock("next/cache", () => ({ revalidatePath: vi.fn() }));
vi.mock("@cap/web-backend", () => import("@cap/web-backend/src/Database"));
vi.mock("@/lib/Notification", () => ({ createNotification: vi.fn() }));
vi.mock("@/lib/sync-video-storage-names", () => ({}));

const videoId = Video.VideoId.make("video");
const principal: Agent.AgentPrincipal["Type"] = {
	id: User.UserId.make("agent-user"),
	email: "agent@example.com",
	activeOrganizationId: Organisation.OrganisationId.make("org"),
	scopes: new Set(["caps:comment"]),
	tokenId: "token",
	tokenKind: "agent",
	expiresAt: null,
};

const replyTo = async (
	parentId: string,
	parentOf: Record<string, string | null>,
	media: string[] = [],
) => {
	let idempotencyRow: unknown[] = [];
	const savedCommentParams: unknown[][] = [];
	const tx = drizzle(async (statement, params) => {
		if (statement.startsWith("insert into `agent_api_idempotency`")) {
			const [id, userId, operation, keyHash, requestHash] = params;
			idempotencyRow = [
				id,
				userId,
				operation,
				keyHash,
				requestHash,
				"pending",
				null,
				null,
				"2099-01-01 00:00:00",
				"2026-01-01 00:00:00",
				"2026-01-01 00:00:00",
			];
		}
		if (statement.includes("from `agent_api_idempotency`")) {
			return { rows: [idempotencyRow] };
		}
		if (statement.includes("from `comments`")) {
			const id = Object.keys(parentOf).find((known) => params.includes(known));
			if (!id) return { rows: [] };
			if (params.includes("text") && media.includes(id)) return { rows: [] };
			const type = media.includes(id) ? "video" : "text";
			return { rows: [[id, type, parentOf[id]]] };
		}
		if (statement.startsWith("insert into `comments`")) {
			savedCommentParams.push(params);
		}
		return { rows: [{ affectedRows: 1, insertId: 0 }] };
	});
	const client = {
		transaction: (run: (transaction: typeof tx) => Promise<unknown>) => run(tx),
	} as unknown as DbClient;

	const response = await Effect.runPromise(
		createAgentFeedback({
			videoId,
			principal,
			type: "text",
			content: "Third message in the thread",
			timestampMs: null,
			parentCommentId: Comment.CommentId.make(parentId),
			idempotencyKey: "reply-key-1",
			requestId: "request",
			durationMs: null,
		}).pipe(
			Effect.provideService(
				Database,
				Database.make({ use: (run) => Effect.promise(() => run(client)) }),
			),
		),
	);
	return { response, savedCommentParams };
};

beforeEach(() => {
	vi.mocked(createNotification).mockReset().mockResolvedValue(undefined);
});

describe("agent replies", () => {
	it.each([
		["a reply", "reply"],
		["a reply that was already nested too deep", "deepest"],
	])(
		"joins the top-level comment's thread when replying to %s",
		async (_, id) => {
			const { response, savedCommentParams } = await replyTo(id, {
				root: null,
				reply: "root",
				nested: "reply",
				deepest: "nested",
			});

			expect(response.parentCommentId).toBe("root");
			expect(savedCommentParams).toEqual([expect.arrayContaining(["root"])]);
			expect(createNotification).toHaveBeenCalledWith(
				expect.objectContaining({ type: "reply", parentCommentId: "root" }),
			);
		},
	);

	it("passes a recorded reply on the way up to the top-level comment", async () => {
		const { response } = await replyTo(
			"nested",
			{ root: null, recorded: "root", nested: "recorded" },
			["recorded"],
		);

		expect(response.parentCommentId).toBe("root");
	});

	it("joins the highest reply left when the top-level comment was deleted", async () => {
		const { response } = await replyTo("nested", {
			reply: "deleted-root",
			nested: "reply",
		});

		expect(response.parentCommentId).toBe("reply");
		expect(createNotification).toHaveBeenCalledWith(
			expect.objectContaining({ parentCommentId: "reply" }),
		);
	});

	it("does not reply to a recording", async () => {
		await expect(
			replyTo("recorded", { recorded: null }, ["recorded"]),
		).rejects.toThrow();
	});

	it.each([null, ""])(
		"replies directly to a top-level comment with parent %j",
		async (parentCommentId) => {
			const { response, savedCommentParams } = await replyTo("root", {
				root: parentCommentId,
			});

			expect(response.parentCommentId).toBe("root");
			expect(savedCommentParams).toEqual([expect.arrayContaining(["root"])]);
		},
	);
});
