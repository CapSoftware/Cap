import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("server-only", () => ({}));
vi.mock("@cap/web-backend", () => ({
	withInProcessAgentPrincipal: (request: Request) => request,
}));
const limits = vi.hoisted(() => ({ limited: false, downloads: 0 }));
vi.mock("@/lib/rate-limit", () => ({
	firewallRequestHeaders: () => new Headers(),
	isRateLimited: async () => limits.limited,
	RATE_LIMIT_IDS: { MCP_CLIENT_METADATA: "rl_mcp_client_metadata" },
}));
vi.mock("@/lib/mcp-auth", () => ({
	mcpIssuer: () => "https://cap.so",
}));
vi.mock("@/lib/public-https", async (importOriginal) => ({
	...(await importOriginal<typeof import("@/lib/public-https")>()),
	readPublicHttpsText: async () => {
		limits.downloads += 1;
		return JSON.stringify({
			client_id: "https://client.example/metadata.json",
			redirect_uris: ["https://client.example/callback"],
		});
	},
}));

const state = vi.hoisted(() => ({
	transcript: "",
	comments: 0,
	commentsDisabled: false,
	revision: "rev-1",
	reads: [] as string[],
	writes: [] as { method: string; path: string; body: unknown }[],
}));
const commentType = (index: number) =>
	index % 3 === 1 ? "audio" : index % 3 === 2 ? "video" : "text";
const handler = async (request: Request) => {
	const path = new URL(request.url).pathname.replace("/api/v1", "");
	if (request.method !== "GET") {
		state.writes.push({
			method: request.method,
			path,
			body: await request.json().catch(() => null),
		});
		return Response.json({ ok: true });
	}
	state.reads.push(path);
	if (path.endsWith("/comments"))
		return Response.json(
			state.commentsDisabled
				? {
						id: "video-1",
						status: "unavailable",
						reason: "CONTENT_DISABLED",
						comments: null,
					}
				: {
						id: "video-1",
						status: "available",
						reason: null,
						comments: Array.from({ length: state.comments }, (_, index) => ({
							id: `comment-${index}`,
							type: commentType(index),
							content: commentType(index) === "text" ? `Comment ${index}` : "",
							timestampMs: index * 1_000,
							durationMs: commentType(index) === "text" ? null : 4_000,
							parentCommentId: null,
							url: `https://cap.so/s/video-1?comment=comment-${index}`,
							mediaUrl:
								commentType(index) === "text"
									? null
									: `https://cap.so/media/comment-${index}`,
							createdAt: "2026-12-17T00:00:00.000Z",
							updatedAt: "2026-12-17T00:00:00.000Z",
							author: { id: "owner", name: "Owner" },
						})),
					},
		);
	if (path.endsWith("/transcript"))
		return Response.json({
			revision: state.revision,
			cues: [
				{ startMs: 0, endMs: 1_000, text: "One" },
				{ startMs: 1_000, endMs: 2_000, text: "Two" },
			],
		});
	return Response.json({
		cap: {
			id: "video-1",
			title: "Demo",
			shareUrl: "https://cap.so/s/video-1",
			createdAt: "2026-12-17T00:00:00.000Z",
			durationMs: 1_000,
			owner: { name: "Owner" },
		},
		summary: { value: "Summary", status: "available" },
		chapters: { value: [] },
		transcript: { status: "available", text: state.transcript },
		comments: { status: "available", value: [] },
	});
};
vi.mock("@/app/api/v1/[...route]/route", () => ({
	GET: handler,
	POST: handler,
	PATCH: handler,
	PUT: handler,
	DELETE: handler,
}));

const caller = {
	userId: "owner",
	email: "owner@example.com",
	activeOrganizationId: "org-1",
	tokenId: "token",
	expiresAt: new Date(Date.now() + 60_000),
	headers: new Headers(),
	scopes: [
		"caps:read",
		"library:read",
		"organizations:read",
		"profile:read",
		"caps:comment",
		"caps:write",
		"caps:upload",
		"library:write",
		"caps:process",
		"analytics:read",
		"notifications:read",
		"notifications:write",
		"caps:delete",
		"organizations:manage",
		"organizations:members",
	],
};

const run = async (name: string, input: Record<string, unknown>) => {
	const { mcpTools } = await import("@/lib/mcp-tools");
	const tool = mcpTools.find((entry) => entry.name === name);
	if (!tool) throw new Error(name);
	return tool.run(caller, input);
};

describe("hosted MCP tool behaviour", () => {
	beforeEach(() => {
		state.transcript = "";
		state.comments = 0;
		state.commentsDisabled = false;
		state.revision = "rev-1";
		state.reads = [];
		state.writes = [];
		limits.limited = false;
		limits.downloads = 0;
	});

	it("marks a cut fetch and points to the share link", async () => {
		state.transcript = "word ".repeat(60_000);
		const result = (await run("fetch", { id: "video-1" })) as {
			text: string;
			metadata: { truncated: boolean };
		};
		expect(result.text.length).toBe(200_000);
		expect(result.text.endsWith("https://cap.so/s/video-1]")).toBe(true);
		expect(result.metadata.truncated).toBe(true);
		state.transcript = "short";
		const short = (await run("fetch", { id: "video-1" })) as {
			metadata: { truncated: boolean };
		};
		expect(short.metadata.truncated).toBe(false);
	});

	it("pages through comments", async () => {
		state.comments = 450;
		const first = (await run("caps_comments", { id: "video-1" })) as {
			comments: unknown[];
			nextOffset: number | null;
		};
		expect(first.comments).toHaveLength(200);
		expect(first.nextOffset).toBe(200);
		const last = (await run("caps_comments", {
			id: "video-1",
			offset: 400,
		})) as { comments: { id: string }[]; nextOffset: number | null };
		expect(last.comments).toHaveLength(50);
		expect(last.comments[0]?.id).toBe("comment-400");
		expect(last.nextOffset).toBeNull();
	});

	it("reads comments from the comments route, not the full context", async () => {
		state.comments = 3;
		const result = (await run("caps_comments", { id: "video-1" })) as {
			status: string;
			total: number;
			comments: {
				id: string;
				type: string;
				content: string;
				durationMs: number | null;
				url: string;
				mediaUrl: string | null;
			}[];
		};
		expect(state.reads).toEqual(["/caps/video-1/comments"]);
		expect(result.status).toBe("available");
		expect(result.total).toBe(3);
		expect(result.comments.map((comment) => comment.type)).toEqual([
			"text",
			"audio",
			"video",
		]);
		expect(result.comments[1]).toMatchObject({
			id: "comment-1",
			content: "",
			durationMs: 4_000,
			url: "https://cap.so/s/video-1?comment=comment-1",
			mediaUrl: "https://cap.so/media/comment-1",
		});
	});

	it("reports disabled comments without a list", async () => {
		state.commentsDisabled = true;
		const result = await run("caps_comments", { id: "video-1" });
		expect(result).toEqual({
			id: "video-1",
			status: "unavailable",
			total: 0,
			comments: [],
			nextOffset: null,
		});
	});

	it("edits transcript cues only on the expected revision", async () => {
		await run("caps_transcript_update", {
			id: "video-1",
			expectedRevision: "rev-1",
			edits: [{ index: 1, text: "Second" }],
			confirmed: true,
		});
		expect(state.writes).toEqual([
			{
				method: "PUT",
				path: "/caps/video-1/transcript",
				body: {
					expectedRevision: "rev-1",
					cues: [
						{ startMs: 0, endMs: 1_000, text: "One" },
						{ startMs: 1_000, endMs: 2_000, text: "Second" },
					],
				},
			},
		]);
		state.revision = "rev-2";
		await expect(
			run("caps_transcript_update", {
				id: "video-1",
				expectedRevision: "rev-1",
				edits: [{ index: 0, text: "Changed" }],
				confirmed: true,
			}),
		).rejects.toMatchObject({ code: "CONFLICT" });
		expect(state.writes).toHaveLength(1);
	});

	it("refuses imports that are not public HTTPS links", async () => {
		for (const url of [
			"http://example.com/video.mp4",
			"https://127.0.0.1/video.mp4",
			"https://localhost/video.mp4",
			"https://example.com:8443/video.mp4",
			"file:///etc/passwd",
		])
			await expect(
				run("caps_import_url", { url, confirmed: true }),
			).rejects.toMatchObject({ code: "INVALID_REQUEST" });
		expect(state.writes).toHaveLength(0);
	});

	it("does not cache a skipped metadata download", async () => {
		const { getMcpClientMetadata } = await import("@/lib/mcp-client-metadata");
		const clientId = "https://client.example/metadata.json";
		limits.limited = true;
		expect(await getMcpClientMetadata(clientId, () => true)).toBeNull();
		expect(limits.downloads).toBe(0);
		limits.limited = false;
		expect(await getMcpClientMetadata(clientId, () => true)).toMatchObject({
			clientId,
		});
		expect(limits.downloads).toBe(1);
	});

	it("shows the plan notice only for real plan errors", async () => {
		const { mcpToolFailure } = await import("@/lib/mcp-tools");
		const { McpAgentApiError } = await import("@/lib/mcp-agent-api");
		const text = (status: number, code: string, message: string) =>
			mcpToolFailure(new McpAgentApiError(status, code, message)).content[0]
				?.text;
		expect(text(403, "FORBIDDEN", "Cap Pro is required for analytics")).toMatch(
			/not available on your current plan/,
		);
		expect(
			text(403, "FORBIDDEN", "Importing from Loom requires Cap Pro"),
		).toMatch(/not available on your current plan/);
		expect(
			text(
				400,
				"REQUEST_FAILED",
				'Expected "admin" | "member", actual "Admin" in "billing:read" | "developer:read"',
			),
		).toBe("Cap could not complete this request");
		expect(
			text(409, "CONFLICT", "An upgrade of this space is in progress"),
		).toBe("An upgrade of this space is in progress");
		expect(text(404, "NOT_FOUND", "No pro folder here")).toBe(
			"No pro folder here",
		);
	});
});
